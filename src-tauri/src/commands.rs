// Tauri 命令层：前端 invoke('action', {payload}) 的动作分发
use crate::inject;
use crate::keys;
use crate::secrets;
use crate::proxy::Proxy;
use crate::quota::fetch_quota;
use crate::registry::{self as reg, AppDef};
use crate::space;
use crate::state;
use crate::{procs, swap};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct AppState {
    pub proxy: Arc<Proxy>,
}

/// 账本的读-改-写必须整段串行。以前每条命令都在主线程上跑，天然排队；
/// 把带网络请求的 action 挪到工作线程之后，不自己上一把锁就会出现
/// "一个动作还拿着旧账本改，另一个已经把新的写回去了"——丢的是换号记录和账号目录指向。
/// **只有命令入口能拿这把锁**：run_action 内部 swap/state/gateway 那些写入跟它在
/// 同一个调用栈上，再拿一次就是自死锁。
static CMD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn cmd_guard() -> std::sync::MutexGuard<'static, ()> {
    CMD_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// 登录用的账号目录。有实例档案就用它自己的 data_dir（多开的每个号各一个 CODEX_HOME）；
/// 原地账号没有独立目录，退回产品默认档案（~/.codex）——不新建目录，
/// 免得为一个从未建卡的号在 instances/ 下留空壳。
fn login_slot_dir(app_id: &str, name: &str) -> Option<PathBuf> {
    if let Some(m) = reg::find_instance(app_id, name) {
        let d = m["data_dir"].as_str().unwrap_or("").trim().to_string();
        if !d.is_empty() {
            return Some(PathBuf::from(d));
        }
    }
    reg::profile_dir(app_id)
}

static SCAN_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn scan_stamp() -> String {
    let t = SCAN_AT.load(std::sync::atomic::Ordering::Relaxed);
    if t == 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(t as i64, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}

// 启动、托盘、旧 action 与扫描按钮走同一条提交路径。慢探测不持有全局命令锁。
pub fn do_rescan() -> Value {
    static SCAN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _scan = match SCAN.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::WouldBlock) => return err("正在扫描 Agent，请稍候查看结果"),
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
    };
    let before = crate::installation_watch::fingerprint();
    let result = crate::inventory::scan();
    if result["ok"] != true { return result; }
    crate::installation_watch::completed(before);
    // 顺手抽出各程序真实图标，侧栏要用
    let pairs: Vec<(String, String)> = reg::all_apps()
        .iter()
        .filter_map(|a| reg::resolve_exe(a).map(|p| (a.id.clone(), p.to_string_lossy().into_owned())))
        .collect();
    crate::icons::refresh(&pairs);
    SCAN_AT.store(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        std::sync::atomic::Ordering::Relaxed,
    );
    result
}

fn ok(msg: impl Into<String>) -> Value {
    json!({ "ok": true, "msg": msg.into() })
}
fn err(msg: impl Into<String>) -> Value {
    json!({ "ok": false, "msg": msg.into() })
}

fn num_of(v: &Value) -> Option<f64> {
    match v {
        Value::Null => None,
        Value::Bool(_) => None,
        Value::Number(_) => v.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// 在两级结构里定位某个站点下的 key
fn find_key(site_id: &str, key_id: &str) -> Option<Value> {
    keys::sites()
        .iter()
        .find(|p| p["id"].as_str() == Some(site_id))
        .and_then(|p| p["keys"].as_array())
        .and_then(|ks| {
            ks.iter()
                .find(|k| k["id"].as_str() == Some(key_id))
                .cloned()
        })
}

/// 连同所属站点一起取回来：Base URL 现在挂在站点上，
/// 测活/拉模型/抓额度都得先看 key 自己有没有覆盖，没有就用站点的接入点。
fn find_pair(site_id: &str, key_id: &str) -> Option<(Value, Value)> {
    let site = keys::sites()
        .into_iter()
        .find(|p| p["id"].as_str() == Some(site_id))?;
    let key = site["keys"]
        .as_array()?
        .iter()
        .find(|k| k["id"].as_str() == Some(key_id))
        .cloned()?;
    Some((site, key))
}

#[tauri::command]
pub fn get_meta(app: String, name: String) -> Value {
    let m = match reg::find_instance(&app, &name) {
        Some(m) => m,
        None => return json!({}),
    };
    let mut out = serde_json::Map::new();
    for k in [
        "token",
        "quota_url",
        "quota_path",
        "quota_headers",
        "quota_adapter",
    ] {
        out.insert(
            k.into(),
            m.get(k).cloned().unwrap_or(Value::String(String::new())),
        );
    }
    Value::Object(out)
}

/// 手动登记一个本机程序：自动扫描认不出的（绿色版 / 没快捷方式 / 名字不含 AI 关键词）
#[tauri::command]
pub async fn add_app(exe: String, name: Option<String>) -> Value {
    let _g = cmd_guard();
    let exe = exe.trim().trim_matches('"').replace('/', "\\");
    let p = Path::new(&exe);
    if !p.is_absolute() || !p.is_file() || !p.extension().is_some_and(|e| ["exe","cmd","bat"].iter().any(|x| e.eq_ignore_ascii_case(x))) {
        return err("请选择本机已有的 .exe、.cmd 或 .bat 程序文件");
    }
    let name = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    if name.is_empty() {
        return json!({ "ok": false, "msg": "给这个程序起个名字" });
    }
    if crate::inventory::classifier::maintenance_entry(&name, &exe) {
        return err("这是安装、卸载或维护程序，请选择应用的主程序");
    }
    // 这个 exe 属于某个内置产品、但本机原登记路径失效：直接修内置条目，
    // 不再新增一张同名卡（以前会被下面的同名检查挡成“已经在列表里了”）。
    reg::invalidate_app_paths();
    let target = match reg::adopt_exe_for_candidate(&name, &exe) {
        Ok(id) => id, Err(e) => return err(format!("路径未保存。{e}")),
    };
    if let Some(app_id) = target {
        let shown = reg::app_def(&app_id).map(|a| a.name).unwrap_or(app_id.clone());
        return json!({
            "ok": true, "app": app_id,
            "msg": format!("已把「{}」接到这台机器的安装位置：{}", shown, exe),
        });
    }
    let base = p
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if let Some(dup) = reg::all_apps_raw()
        .into_iter()
        .find(|a| {
            reg::resolve_exe(a).is_some_and(|path|
                crate::discover::norm_path(&path.to_string_lossy()) == crate::discover::norm_path(&exe)
                || (!crate::discover::generic_exe(&base) && reg::exe_name(a).to_lowercase() == base))
        })
    {
        let hint = if reg::hidden().contains(&dup.id) { "已隐藏，可在设置 → 高级中恢复" } else { "已在列表中" };
        return err(format!("「{}」{hint}", dup.name));
    }
    if reg::all_apps_raw().iter().any(|a| a.id == reg::custom_id(&name)
        || crate::discover::norm(&a.name) == crate::discover::norm(&name)) {
        return err("已有同名程序，但启动文件不同。请确认文件或改用不同的显示名");
    }
    if let Some(reason)=reg::bad_account_name(&name) { return err(format!("程序名称无效，{reason}")); }
    let def = reg::make_custom(&name, &exe);
    if let Err(e) = reg::save_custom(&def) { return err(e); }
    json!({
        "ok": true,
        "app": def.id,
        "msg": format!("已将「{}」添加到 Agent 列表", def.name),
    })
}

/// 兼容旧 IPC 名称，返回统一的产品报告和可审核线索。
#[tauri::command]
pub async fn scan_inventory() -> Value {
    tauri::async_runtime::spawn_blocking(do_rescan).await
        .unwrap_or_else(|_| json!({"ok":false,"msg":"程序盘点任务异常结束，上次记录未删除"}))
}

/// 选目录对话框：前端拿 {ok, path} 回填输入框
#[tauri::command]
pub fn pick_folder(current: Option<String>) -> Value {
    let (o, m) = space::pick_folder(&current.unwrap_or_default());
    if o {
        json!({ "ok": true, "path": m })
    } else {
        json!({ "ok": false, "msg": m })
    }
}

/// 选一个可执行文件回填「添加本机程序」的路径框
#[tauri::command]
pub fn pick_exe(current: Option<String>) -> Value {
    let (o, m) = space::pick_exe(&current.unwrap_or_default());
    if o {
        json!({ "ok": true, "path": m })
    } else {
        json!({ "ok": false, "msg": m })
    }
}

/// 移除手动添加的条目；自动扫描到的走「隐藏此程序」，两者都不碰账号目录
#[tauri::command]
pub async fn remove_app(app: String) -> Value {
    let _g = cmd_guard();
    if !app.starts_with("custom-") {
        return json!({ "ok": false, "msg": "只有手动添加的程序能移除，自动发现的请用右键「隐藏此程序」" });
    }
    if reg::remove_custom(&app) {
        json!({ "ok": true, "msg": "已从列表移除，账号目录原样保留" })
    } else {
        json!({ "ok": false, "msg": "没找到这条手动添加的记录" })
    }
}

#[tauri::command]
pub fn get_settings() -> Value {
    crate::settings::get()
}

/// 设置改动会写 config.json，跟 action 抢同一份账本 → 一起排队（async 才不会把窗口卡住）
#[tauri::command]
pub async fn set_settings(patch: Value) -> Value {
    let _g = cmd_guard();
    crate::settings::update(&patch)
}

/// 开机自启：交给系统插件写注册表，同时记进设置，保证两处状态一致
#[tauri::command]
pub async fn set_autostart(app: tauri::AppHandle, enable: bool) -> Value {
    use tauri_plugin_autostart::ManagerExt;
    let _g = cmd_guard();
    let plugin = app.autolaunch();
    let r = if enable { plugin.enable() } else { plugin.disable() };
    let result = match r {
        Ok(_) => {
            crate::settings::update(&json!({ "general": { "autostart": enable } }));
            json!({ "ok": true, "msg": if enable { "已开启开机自启" } else { "已关闭开机自启" } })
        }
        Err(e) => json!({ "ok": false, "msg": format!("设置失败：{}", e) }),
    };
    drop(_g);
    crate::sync_tray(&app);
    result
}

/// Key 原文只在复制/编辑时按需取，列表接口一律打码
#[tauri::command]
pub fn get_key_plain(site: String, id: String) -> String {
    keys::get_key_plain(&site, &id)
}

/// async：Tauri 把它丢给工作线程。build_state 每轮要做进程快照（冷启 300ms+）、
/// 逐账号数档案文件（identity::inspect，实测 250-300ms）、EnumWindows——以前是同步命令，
/// 全部跑在主线程上，前端每 4 秒 invoke 一次，滚动/缩放正好撞上就被卡住几百毫秒。
#[tauri::command]
pub async fn get_state(app: tauri::AppHandle, state_ref: tauri::State<'_, AppState>, home_only: Option<bool>, with_icons: Option<bool>) -> Result<Value, String> {
    // 这一条只在窗口可见时每 4 秒来一次，正好当"界面还活着"的心跳：
    // 用量采集靠它决定是 3 分钟一轮（可见）还是 10 分钟一轮（收托盘）。
    crate::usage_dashboard::note_ui_activity();
    let proxy = state_ref.proxy.clone();
    let out = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_autostart::ManagerExt;
        let mut data = if home_only == Some(true) { state::home_state_with(&proxy, with_icons.unwrap_or(false)) }
        else { state::build_state(&proxy) };
        data["card_status"] = crate::task_card::snapshot();
        if let Ok(enabled) = app.autolaunch().is_enabled() {
            data["settings"]["general"]["autostart"] = json!(enabled);
        }
        data
    }).await.map_err(|e| e.to_string());
    if let Ok(value) = &out { state::note_payload_size(value); }
    out
}

#[tauri::command]
pub async fn get_startup_catalog() -> Result<Vec<Value>, String> {
    tauri::async_runtime::spawn_blocking(state::startup_catalog).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_proxy_details(state_ref: tauri::State<'_, AppState>) -> Result<Value, String> {
    let proxy = state_ref.proxy.clone();
    tauri::async_runtime::spawn_blocking(move || state::proxy_details(&proxy)).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn startup_painted(elapsed_ms: u32) {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| crate::lifecycle::note(&format!("首页程序列表已绘制，页面启动后 {elapsed_ms} ms")));
}

#[tauri::command]
pub async fn usage_dashboard(force: Option<bool>) -> Result<Value, String> {
    // 用量页开着时它每 30 秒来要一次：这时才值得回到 60 秒一轮的采集节奏。
    crate::usage_dashboard::note_dashboard_asked();
    tauri::async_runtime::spawn_blocking(move || crate::usage_dashboard::snapshot(force.unwrap_or(false)))
        .await.map_err(|_| "本地用量采集未完成，请重新刷新".to_string())
}

/// Lightweight in-memory telemetry; never rescans usage histories or sends network requests.
#[tauri::command]
pub fn usage_request_monitor() -> Value { crate::gateway_monitor::snapshot() }

/* ---------------- 一键刷新全部额度 ----------------
   首页那颗按钮要"把所有 Agent 所有账号的额度读一遍"。十几个账号挨个读，官网那条还要
   建隐藏窗口调三次接口，整轮是分钟级的——绝不能挂在一次 invoke 上。所以：
   任务本体跑在单独线程里，界面每 4 秒读一份进度快照画进度条。 */
static ALLJOB: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

/// 给界面看的那份进度快照（没有任务时是 Null）
pub fn alljob() -> Value {
    ALLJOB.lock().ok().and_then(|g| g.clone()).unwrap_or(Value::Null)
}

fn job_patch(f: impl FnOnce(&mut Value)) {
    if let Ok(mut g) = ALLJOB.lock() {
        if let Some(j) = g.as_mut() {
            f(j);
        }
    }
}

/// 起一轮全量刷新。已经在跑就直接复用，不排队——连点两下不该变成两轮。
/// 返回 false = 已经有一轮在跑。
pub fn spawn_refresh_all(app: &tauri::AppHandle) -> bool {
    {
        let g = ALLJOB.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().map(|j| j["running"].as_bool() == Some(true)).unwrap_or(false) {
            return false;
        }
    }
    // 清单先摊平：只有"有账号卡、而且这个产品有读数通道"的才排进去。
    // 账号卡隐藏是总开关（她 2026-12-05）：隐藏的号连读都别读——首页那一轮全量刷新
    // 不该去碰被藏起来的账号，读到失败还会把红字挂在首页日志里。
    let mut jobs: Vec<(String, String, String)> = Vec::new();
    for a in reg::all_apps() {
        if reg::resolve_exe(&a).is_none() {
            continue;
        }
        if crate::local_quota::store_for(&a.id).is_none() && !crate::webquota::supports(&a.id) {
            continue;
        }
        for m in reg::load_instances(&a.id) {
            if m["hidden"].as_bool() == Some(true) {
                continue;
            }
            let n = m["name"].as_str().unwrap_or("").to_string();
            if !n.is_empty() {
                jobs.push((a.id.clone(), a.name.clone(), n));
            }
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    *ALLJOB.lock().unwrap_or_else(|p| p.into_inner()) = Some(json!({
        "running": true, "done": 0, "total": jobs.len(), "current": "",
        "ok": 0, "fail": 0, "log": [], "started_at": now, "finished_at": 0.0,
    }));
    let handle = app.clone();
    std::thread::spawn(move || {
        use tauri::Manager;
        let st = handle.state::<AppState>();
        let (mut ok, mut fail) = (0usize, 0usize);
        let mut log: Vec<Value> = Vec::new();
        for (i, (aid, aname, nm)) in jobs.iter().enumerate() {
            job_patch(|j| j["current"] = json!(format!("{aname} / {nm}")));
            // 直接复用卡片上那颗「↻ 刷新额度」的同一条路（官网逐包 → 退本机汇总），
            // 免得两条路各写一遍、说法还不一样。这里**不拿** CMD_LOCK：
            // 整轮是分钟级的，拿着它界面上的其它动作全得排队。
            let r = if crate::qoder_account::supports(aid) {
                reg::find_instance(aid,nm).map(|card|crate::qoder_account::refresh(aid,&card))
                    .unwrap_or_else(||err("账号卡已删除"))
            } else { run_action("quota_refresh", aid, nm, &json!({}), &st) };
            let good = r["ok"].as_bool() == Some(true);
            if good {
                ok += 1;
            } else {
                fail += 1;
            }
            log.push(json!({
                "app": aname, "name": nm, "ok": good,
                "msg": r["msg"].as_str().unwrap_or("").chars().take(160).collect::<String>(),
            }));
            job_patch(|j| {
                j["done"] = json!(i + 1);
                j["ok"] = json!(ok);
                j["fail"] = json!(fail);
                j["log"] = json!(log.clone());
            });
        }
        let end = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        job_patch(|j| {
            j["running"] = json!(false);
            j["finished_at"] = json!(end);
            j["current"] = json!("");
        });
    });
    true
}

/// 同步命令跑在主线程上，任何耗时实现都会把整个窗口冻住（标题栏挂「未响应」，
/// 网络请求一等就是几十秒）。带网络/磁盘等待的动作一律 async：Tauri 会把它们
/// 丢给工作线程执行，主线程只管画界面。
/// （Tauri 规定：入参带引用的 async 命令必须返回 Result，所以错误一律包在 Ok 里，
/// 业务失败还是走 `{ok:false,msg}` 那套，前端不用改）
#[tauri::command]
pub async fn action(
    handle: tauri::AppHandle,
    payload: Value,
) -> Result<Value, String> {
    // Desktop IPC only. Remote control cannot enroll or activate automatic profiles.
    if matches!(payload["action"].as_str(),Some("adaptive_create"|"adaptive_open"|"adaptive_switch"|"adaptive_focus"|"adaptive_bind"|"adaptive_unbind")) {
        return tauri::async_runtime::spawn_blocking(move || match crate::agent_capabilities::profiles::action(&payload){
            Ok(msg)=>ok(msg),Err(msg)=>err(msg),
        }).await.map_err(|_|"自动适配任务异常结束".into());
    }
    if crate::qoder_account::supports(payload["app"].as_str().unwrap_or("")) ||
        crate::antigravity::onboarding_action(&payload) || matches!(payload["action"].as_str().unwrap_or(""),
        "key_group_update" | "key_probe_once" | "key_catalog_check" | "group_models" | "key_probe_cancel"
        | "discovery_view" | "discovery_decide" | "discovery_rules" | "discovery_roots" | "rescan" | "plan_fetch" | "launch_and_sync" | "plans_login_open" | "plans_jar_park" | "relay_detect" | "relay_probe" | "relay_claim" | "relay_login_open" | "relay_capture_token" | "relay_setup" | "relay_setup_progress" | "profile_open" | "profile_create" | "profile_start_account"
        // 登录后的那条轮询现在会真到官网认一次人（妙手：认不出 userId 就不算登进来），
        // 最坏等一个连接超时。4 秒一轮压在异步执行线程上会把别的 action 一起拖住。
        | "web_session") {
        // 网络/盘点等待不占用异步执行线程；窗口可继续响应。
        return tauri::async_runtime::spawn_blocking(move || service_action(&handle, &payload))
            .await
            .map_err(|_| "密钥工具任务异常结束".to_string())?;
    }
    service_action(&handle, &payload)
}

/// action 的传输无关本体：桌面 Tauri IPC 和 Web 远程控制（remote.rs）走同一条分发路，
/// 锁策略与 catch_unwind 只此一份。payload 形如 {action, app?, name?, ...}。
pub fn service_action(handle: &tauri::AppHandle, payload: &Value) -> Result<Value, String> {
    use tauri::Manager;
    let state_ref = handle.state::<AppState>();
    let act = payload["action"].as_str().unwrap_or("").to_string();
    if act == "rescan" { return Ok(do_rescan()); }
    if matches!(act.as_str(), "discovery_view" | "discovery_decide" | "discovery_rules" | "discovery_roots") {
        let _guard = cmd_guard();
        return Ok(crate::inventory::handle_action(payload).unwrap_or_else(|| err("未知程序审核动作")));
    }
    if matches!(act.as_str(), "key_group_update" | "key_probe_once" | "key_catalog_check" | "group_models" | "key_probe_cancel") {
        // 此工具内部只在快照和落账时拿锁；不能经过下面的全局 CMD_LOCK。
        return Ok(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            keys::key_tools_action(&act, payload).unwrap_or_else(|| err("未知密钥工具动作"))
        })).unwrap_or_else(|_| err("密钥工具内部错误，请稍后重试")));
    }
    // 「一键刷新全部额度」不在这里同步跑：十几个账号挨个读，官网那条还要建隐藏窗口，
    // 一路同步下去窗口要冻好几分钟。起个后台任务，界面靠 4 秒一轮的进度自己看。
    if act == "refresh_all" {
        let started = spawn_refresh_all(handle);
        return Ok(json!({
            "ok": true, "started": started,
            "msg": if started { "已经开始逐个读各账号的额度" } else { "上一轮还在跑，等它跑完" },
        }));
    }
    let app_id = payload["app"].as_str().unwrap_or("").to_string();
    let name = payload["name"].as_str().unwrap_or("").to_string();
    if crate::qoder_account::supports(&app_id) {
        if let Some(result) = crate::qoder_account::action(&act,&app_id,&name,payload) { return Ok(result); }
        if matches!(act.as_str(),"quota_refresh"|"pull_local"|"web_fetch") {
            return Ok(match reg::find_instance(&app_id,&name) {
                Some(card) => crate::qoder_account::refresh(&app_id,&card),
                None => err("请先创建账号卡，再读取这张卡的额度"),
            });
        }
    }
    // 网络型动作：等响应的那几秒**不持全局锁**。以前整个 action 都持锁跑，
    // 站点不通时一次 key_test 能把加载、建卡、保存全部挡在门外——
    // 她测完 B.ai（连接超时）想录云知声，站点就是存不进去（2026-10-17 实测）。
    // 这三个分支内部自己按「锁内快照 → 锁外探测 → 锁内重读落账」分段拿锁。
    // ⚠ 这里**不许**再拿一次 CMD_LOCK（2026-10-18 修的死锁）：
    // v2.1.5 把网络动作改成"锁外探测"时，函数开头那一句 `let _g = cmd_guard();` 忘了删，
    // 于是下面第 371 行又锁一次——std::sync::Mutex 不可重入，同一个线程第二次 lock
    // 直接卡死。表现是**所有** action 都永远不返回：向导里「打开客户端登录」「读取登录状态」
    // 点了没反应、建卡/换号/领取全部无声失败，而 4 秒一轮的状态刷新（另一条命令）照常，
    // 所以界面看着是活的。锁只在真正落账的那一段拿。
    // Qoder 的探测/一键也走这条"锁外探测"的路：它们要等上游响应（国内版那条探测最坏 25 秒），
    // 持锁跑就是"点了没反应、别的动作全被挡"——2026-10-20 实测复现过。
    if lock_free_action(&act, &app_id, payload) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_action(&act, &app_id, &name, &payload, &state_ref)
        }));
        return Ok(match result {
            Ok(v) => v,
            Err(_) => err("内部错误：动作执行失败，详情见控制台"),
        });
    }
    let _g = cmd_guard();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_action(&act, &app_id, &name, &payload, &state_ref)
    }));
    drop(_g);
    if matches!(act.as_str(), "proxy_start" | "proxy_stop") {
        crate::sync_tray(handle);
    }
    Ok(match result {
        Ok(v) => v,
        Err(_) => err("内部错误：动作执行失败，详情见控制台"),
    })
}

/// 小爱读数动作本身（是否真无锁还要按 app_id 是不是小爱来定，见 lock_free_action）。
pub(crate) fn xiaoai_read_action(act: &str) -> bool {
    matches!(act, "pull_local" | "quota_refresh" | "fetch_quota")
}

/// 哪些动作不压全局 CMD_LOCK：长等待/网络/起子进程的动作持锁跑就是把整台驾驶舱点不动。
/// 抽成函数便于单测钉住路由，别再把 launch_and_sync 这类漏回持锁分支。
pub(crate) fn lock_free_action(act: &str, app_id: &str, payload: &Value) -> bool {
    // 小爱读数要起只读 Python（最坏 10 秒超时），不能压全局锁；但只对小爱生效，
    // 其他产品的 quota_refresh 仍依赖外层锁做读-改-写，别误伤（m1）。
    let xiaoai_read = crate::machine::xiaoai::supports(app_id) && xiaoai_read_action(act);
    xiaoai_read
        || matches!(act, "profile_open" | "profile_create" | "profile_start_account")
        // Trae 浏览器授权：要等用户到浏览器里登录（最长 10 分钟），持着全局锁整台驾驶舱就点不动。
        // apply 也要在这条路上——它内部走 profile_windows::card_dir，而那里会再拿一次 cmd_guard。
        || act.starts_with("trae_oauth_")
        // 官方登录（浏览器）：要开 WebView2 窗口、等用户到官网登录、联网读账号与额度，
        // 一条都可能等十几秒；apply 里还会走 authpack::restore（写客户端登录文件），
        // 持着全局锁就是整台驾驶舱点不动。
        || act.starts_with("browser_login_")
        || crate::antigravity::onboarding_action(payload)
        || act.starts_with("chatgpt_") || act.starts_with("zcproxy_")
        || app_id == "zcode"
        || matches!(
            act,
            "key_test" | "key_probe_models" | "key_models" | "key_chat"
                | "qproxy_probe" | "qproxy_oneclick"
                | "qproxy_cn_login" | "qproxy_cn_bridge"
                | "wproxy_probe" | "wproxy_oneclick"
                | "astudio_probe" | "astudio_oneclick" | "astudio_test" | "astudio_refresh"
                // MiniMax 的 test 要等上游模型回话、oneclick 要起反代，同样不压全局锁
                | "minimax_probe" | "minimax_oneclick" | "minimax_test" | "minimax_refresh"
                // 起桥要等端口、测试要等模型回话，都不能压着全局锁
                | "qwbridge_start" | "qwbridge_stop" | "qwbridge_test" | "qwbridge_oneclick"
                // 妙手的 test 要等整个云端回合跑完（最坏几十秒）、oneclick 要起反代
                | "pawbridge_test" | "pawbridge_probe" | "pawbridge_oneclick"
                // 豆包的 test 一样要等一整轮云端 SSE 收完（首次还可能先跑一次 agenthub 刷凭据）
                | "doubao_test" | "doubao_model_ids"
                // 签到这三条要等上游回话（本机网络被 TLS 停等拖的时候一次十几秒）：
                // 只改 checkin.json，自己已经用 LEDGER_WRITE / CLAIM_WRITE 串行，
                // 不该再把整台驾驶舱压在 CMD_LOCK 后面
                | "checkin_claim" | "checkin_refresh_one"
                // 导出只写一个 CSV 文件（自带路径，不碰共享状态）；开文件夹就起个 explorer。
                | "checkin_export" | "reveal_dir" | "plan_fetch" | "plans_login_open" | "plans_jar_park"
                // 中转站三件：认框架（三四个 HEAD 探测）、读状态、签一次，全要等网络
                | "relay_detect" | "relay_probe" | "relay_claim" | "relay_login_open" | "relay_capture_token"
                // 一键接上要开登录窗、等用户登录、等轮询，最坏等几分钟——放异步线程
                | "relay_setup" | "relay_setup_progress"
                // 「打开客户端并等它同步额度」最坏要等 90 秒：持着全局锁就是整个驾驶舱点不动
                | "launch_and_sync"
                // 问一句「官网上登录上了没有」现在要真到官网认一次人（妙手：认不出 userId
                // 就不算登进来），最坏等一个连接超时。它只读、不落盘任何状态，别压着全局锁
                // ——4 秒一轮的轮询压住锁，界面就整片点不动。
                | "web_session"
        )
}

fn run_action(act: &str, app_id: &str, name: &str, payload: &Value, st: &AppState) -> Value {
    if let Some(result) = crate::machine::xiaoai::handle_action(act, app_id, name, payload) { return result; }
    if matches!(act, "profile_create" | "profile_open" | "profile_start_account") {
        return match procs::profile_windows::open(app_id, name, act) {
            Ok(msg) => ok(msg), Err(msg) => err(msg),
        };
    }
    // Trae CN 浏览器授权登录：起本地回环、把浏览器送到授权页，回调带回 token。
    // 不走客户端登录态，所以不会把默认档案里原来那个号踢下线（2026-12-14 用户要求）。
    if crate::trae_auth::is_action(act) {
        let mut v = match act {
            "trae_oauth_start" => match crate::trae_auth::start(
                payload["enterprise"].as_bool().unwrap_or(false),
            ) {
                Ok(v) => v,
                Err(msg) => return err(msg),
            },
            "trae_oauth_status" | "trae_oauth_cancel" => crate::trae_auth::status(
                payload["flow_id"].as_str().unwrap_or(""),
                act == "trae_oauth_cancel",
            ),
            "trae_oauth_apply" => match crate::trae_auth::apply(
                payload["flow_id"].as_str().unwrap_or(""),
                name,
            ) {
                Ok(v) => v,
                Err(msg) => return err(msg),
            },
            _ => return err("未知的 Trae 登录动作"),
        };
        if let Some(o) = v.as_object_mut() {
            o.insert("ok".into(), json!(true));
        }
        return v;
    }
    // 官方登录（浏览器）：驾驶舱自己的 WebView2 窗口登官网，从 cookie 罐里取回登录态。
    if crate::weblogin::is_action(act) {
        let mut v = match crate::weblogin::handle(act, payload, name) {
            Ok(v) => v,
            Err(msg) => return err(msg),
        };
        if let Some(o) = v.as_object_mut() {
            o.insert("ok".into(), json!(true));
        }
        return v;
    }
    if app_id == crate::zcode::APP {
        let mut request = payload.clone(); request["app"] = json!(app_id); request["name"] = json!(name);
        if let Some(result) = crate::zcode::action(act, &request) { return result; }
    }
    if app_id == crate::antigravity::APP {
        let mut request = payload.clone(); request["app"] = json!(app_id); request["name"] = json!(name);
        if let Some(result) = crate::antigravity::action(act, &request) { return result; }
    }
    // 台账 / AI / 福利 / 反代 / 数据根 / 保管箱这些跟产品无关的动作先分流走，
    // 走到下面这道门的，分支里必然要用 AppDef 或实例 meta，才真的要求选中 Agent
    if let Some(v) = app_free(act, payload, st) {
        return v;
    }
    let app: AppDef = match reg::app_def(app_id) {
        Some(a) => a,
        None => return err("未选择 Agent：这一步是针对某个 Agent 的账号的，先在左边选中它"),
    };
    if !crate::agent_capabilities::allows_action(&app,act) {
        return err("此程序目前仅支持启动，账号和登录请在原程序内管理");
    }
    let meta = reg::find_instance(app_id, name);

    match act {
        "seed_sources" => {
            // 给向导「数据来源」那一步用。这里的原则是**只给认得出的信息**：
            // 光摆路径 + 体积，用户分不清哪份是自己天天在用的，等于没问。
            let mut sources = Vec::new();
            let mut default_claimed_by = String::new();
            if let Some(p) = reg::profile_dir(app_id) {
                // junction 只指"换号入口"这一种。整体搬家的迁移联接（C 盘 → D 盘）
                // 也是重解析点，但它指的就是原始档案，不能一起判成已被换号接管——
                // 否则界面上「使用本机现有档案」会被灰掉，接管的报错也跟着误导。
                let junction = reg::is_reparse_point(&p) && !reg::is_relocation_link(&p);
                let moved_to = if reg::is_relocation_link(&p) { reg::reparse_bound_dir(&p) } else { None };
                let has = p.is_dir() && space::dir_has_data(&p);
                // 这份默认档案已经被哪张卡认领了（原地账号就是挂在它上面的）
                default_claimed_by = reg::bound_instance_name(app_id).unwrap_or_default();
                let mut facts = profile_facts(app_id, &p, Some(&default_claimed_by));
                facts["mb"] = json!(if has { space::human_mb(space::dir_size(&p)) } else { 0 });
                let note = if junction {
                    "现在被换号接管着（它是个 junction）——先「还原默认」才能接管".to_string()
                } else if !p.is_dir() {
                    "这个路径还不存在，接管不了".to_string()
                } else if !has {
                    "里面是空的，没有可带过去的对话与记忆".to_string()
                } else if !default_claimed_by.is_empty() {
                    format!("已经被账号「{}」认领了", default_claimed_by)
                } else if let Some(t) = &moved_to {
                    // 说清楚"这不是换号链接"：用户看到 junction 三个字第一反应是被接管了
                    format!("档案整个搬到了 {}（Windows 联接，本机迁移用），接管照常，不搬也不复制", t.display())
                } else {
                    "程序现在打开的就是这一份".to_string()
                };
                sources.push(json!({
                    "origin": "adopt", "kind": "profile",
                    "title": "你一直在用的那份",
                    "label": "本机的原有档案",
                    "path": p.to_string_lossy(),
                    "junction": junction, "has_data": has,
                    "moved_to": moved_to.map(|t| t.to_string_lossy().into_owned()).unwrap_or_default(),
                    "facts": facts,
                    "note": note,
                }));
            }
            for m in reg::load_instances(app_id) {
                let p = PathBuf::from(m["data_dir"].as_str().unwrap_or(""));
                let has = p.is_dir() && space::dir_has_data(&p);
                let nm = m["name"].as_str().unwrap_or("?").to_string();
                let mut facts = profile_facts(app_id, &p, Some(&nm));
                // 卡片上记过的账号名比现读更可靠（这张卡可能已经不是本机当前登录的那个号）
                if facts["who"].as_str().unwrap_or("").is_empty() {
                    facts["who"] = json!(m["quota_account"].as_str().unwrap_or(""));
                }
                facts["mb"] = json!(if has { space::human_mb(space::dir_size(&p)) } else { 0 });
                sources.push(json!({
                    "origin": "copy", "kind": "instance",
                    "title": format!("账号「{}」", nm),
                    "label": format!("已有账号「{}」", nm),
                    "name": nm, "path": p.to_string_lossy(),
                    "junction": false, "has_data": has,
                    "facts": facts,
                    "note": if has { "复制一份过来：对话与记忆都带过来，它本身不动" } else { "里面是空的" },
                }));
            }
            let (rec, rec_src) = resolve_seed(app_id, &app.kind, "auto", None);
            json!({
                "ok": true,
                "sources": sources,
                "recommend": rec,
                "default_claimed_by": default_claimed_by,
                "recommend_from": rec_src.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            })
        }

        "new_instance" => {
            if crate::qoder_account::supports(app_id) {
                if let Err(e)=crate::qoder_account::validate_draft(app_id,payload) {return err(e);}
            }
            if reg::registered_app_id(app_id).is_some() {
                return err("Claude 桌面版的登录由官方客户端管理，请使用“打开客户端”");
            }
            if reg::resolve_exe(&app).is_none() {
                return err(format!("未找到 {} 可执行文件", app.name));
            }
            let existing: Vec<String> = reg::load_instances(app_id)
                .iter()
                .map(|m| m["name"].as_str().unwrap_or("").to_string())
                .collect();
            // 向导会指定名字；没指定就自动取 账号N
            let wanted = payload["name"].as_str().unwrap_or("").trim().to_string();
            if !wanted.is_empty() {
                if let Some(why) = reg::bad_account_name(&wanted) {
                    // why 自己已经是整句（"太长了（最多 60 个字）——括号里的邮箱可以删掉"），
                    // 后面再缀一句"换个名字"会读成两截话
                    return err(format!("账号名{why}"));
                }
            }
            let nm = if !wanted.is_empty() {
                if existing.contains(&wanted) {
                    return err(format!("账号「{}」已存在，换个名字", wanted));
                }
                wanted
            } else {
                let mut n = String::from("账号1");
                for i in 1..9999 {
                    let cand = format!("账号{}", i);
                    if !existing.contains(&cand) {
                        n = cand;
                        break;
                    }
                }
                n
            };
            // Marvis 这类原生桌面端（plain）：不支持独立数据目录，"多开一个账号窗口"
            // 这件事本身就不存在。簿记卡＝把本机那份档案原位登记下来：数据就在程序
            // 自己用的位置，驾驶舱不搬、不复制、不建镜像目录，打开一律走 launch_app。
            // 以前这里一律拒建，她在向导最后一步点"确认无误，建这张卡"直接报错。
            let plain_card = app.kind == "plain";
            let (origin, src) = if plain_card {
                // 卡就挂在程序自己那份档案上（~/.marvis 即使是个 junction 也照挂——
                // 那就是程序的真实入口，换号系统从不对 plain 产品动手）
                let prof = reg::profile_dir(app_id).or_else(|| {
                    reg::resolve_exe(&app)
                        .and_then(|e| e.parent().map(PathBuf::from))
                });
                ("adopt".to_string(), prof)
            } else {
                resolve_seed(app_id, &app.kind, &payload["origin"].as_str().unwrap_or("auto").trim().to_string(), payload["from"].as_str().map(PathBuf::from))
            };
            // 接管＝原地登记：账号目录就是这个默认档案目录本身，不搬进 instances/。
            // 用户天天用的档案留在它本来的位置，驾驶舱只是给它起了个账号名。
            let data_dir = instance_data_dir(
                &origin,
                src.as_ref(),
                &reg::instances_dir(app_id),
                &nm,
            );
            // 认错目录（比如把别的程序的档案认成自己的）会让这张卡"认领"一个不属于它的目录，
            // 之后换号就是拿那个目录开刀。动手前把绝对路径摊出来问一句。
            // plain 簿记卡不搬任何数据（目录就是程序自己那个），没有可认领错的东西，不问。
            let adopt_confirm = if plain_card {
                false
            } else {
                adopt_needs_confirm(&origin, src.as_ref(), payload["confirm_adopt"].as_bool())
            };
            if adopt_confirm {
                let s = src.as_ref().cloned().unwrap_or_default();
                return json!({
                    "ok": false,
                    "need_confirm": "adopt",
                    "source": s.to_string_lossy(),
                    "target": data_dir.to_string_lossy(),
                    "mb": if s.is_dir() { space::human_mb(space::dir_size(&s)) } else { 0 },
                    "msg": "接管原有档案：这个账号直接用默认档案目录本身，不搬也不复制",
                });
            }
            let (used, note) = if plain_card {
                // 簿记卡一个字节都不碰：登录态、对话全在程序自己那份档案里，
                // 驾驶舱只是把这个位置记在卡上
                ("adopt".to_string(), format!(
                    "已登记本机档案：{}（这个程序不能多开，这份档案所有账号共用，账号在客户端里切换）",
                    data_dir.display()
                ))
            } else {
                match space::seed_instance(&app_id, &data_dir, &origin, src.as_deref()) {
                    Ok(v) => v,
                    Err(e) => return err(e),
                }
            };
            let mut meta = json!({
                "name": nm, "app": app_id,
                "workdir": payload["workdir"].as_str().unwrap_or(&dirs_doc_home()),
                "data_dir": data_dir.to_string_lossy(),
                "created": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0),
                "pid": 0,
                "origin": used,
            });
            if let Some(p) = &src {
                meta["seeded_from"] = json!(p.to_string_lossy());
            }
            // 向导在建卡之前就把额度读过了（那时还没有卡片可写），建卡这一步一起落账。
            // 不这么做的话，新卡建出来是空的，得再点一次"读余额"才像话——顺序就白排了。
            for k in [
                "credits",
                "credits_left",
                "credits_total",
                "expires_on",
                "quota_user_id",
                "quota_account",
                "quota_plan",
                "quota_plan_name",
                "quota_groups",
                "quota_source",
                "quota_live_error",
                "quota_detail_source",
                "quota_detail_at",
                "quota_detail_stale",
            ] {
                if let Some(v) = payload.get(k) {
                    if !v.is_null() {
                        meta[k] = v.clone();
                    }
                }
            }
            let now_ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            if meta.get("quota_source").is_some() {
                meta["quota_fetched_at"] = json!(now_ts);
            }
            // 向导带进来的逐笔明细也得记上它自己的来源与时间：后台自动取数靠
            // quota_detail_source == "web" 判断"这张卡的明细要继续走官网"，
            // 漏了这一步，新卡下一轮就被本机那两个汇总数占住、明细再也不更新了。
            if meta.get("quota_groups").is_some() && meta.get("quota_detail_source").is_none() {
                meta["quota_detail_source"] = meta["quota_source"].clone();
                meta["quota_detail_at"] = json!(now_ts);
                meta["quota_detail_stale"] = json!(false);
            }
            // 单窗口换号的产品这台机器上只有一份档案：新卡认领它时，原来那张必须让位，
            // 否则两张卡抢同一个目录，"当前账号是谁"又含混了。
            // 让位只是打个标记（那张卡的历史额度还留着能看），不碰任何档案文件。
            if crate::qoder_account::supports(app_id) {
                if let Err(e)=crate::qoder_account::attach_draft(app_id,payload,&mut meta) {return err(e);}
            }
            if let Some(old) = payload["take_over"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if old != nm {
                    if let Some(mut o) = reg::find_instance(app_id, old) {
                        o["released"] = json!(true);
                        o["released_to"] = json!(nm);
                        reg::save_instance(app_id, &o);
                    }
                }
            }
            // 写盘失败必须当场说清楚：以前这里被 let _ = 吞掉，前端照到"已新建"，
            // 磁盘上却没有文件，下一步换号才报"实例不存在"（DSH 2026-10-17 实测）
            if let Err(e) = reg::save_instance_checked(app_id, &meta) {
                if crate::qoder_account::supports(app_id) {
                    let _=crate::qoder_account::discard_secret(app_id,meta["qoder_card_id"].as_str().unwrap_or(""));
                }
                return err(format!(
                    "建卡失败：{}。账号名字里可能有这个系统不允许的字符，换个名字再试",
                    e
                ));
            }
            if crate::qoder_account::supports(app_id) {
                crate::qoder_account::forget(payload["qoder_request"].as_str().unwrap_or(""));
            }
            let extra = if plain_card {
                "这个程序不支持独立数据目录，卡只作登记用；打开它会连本机这份档案".to_string()
            } else {
                note.clone()
            };
            return json!({
                "ok": true, "origin": used,
                "msg": format!("已新建 {}「{}」。{}。", app.name, nm, extra),
            });
        }

        "launch" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let exe = match reg::resolve_exe(&app) {
                Some(e) => e,
                None => return err(format!("未找到 {} 可执行文件", app.name)),
            };
            let mut workdir = meta["workdir"].as_str().unwrap_or("").to_string();
            if workdir.is_empty() || !Path::new(&workdir).exists() {
                workdir = reg::home().to_string_lossy().into_owned();
            }
            let data_dir = Path::new(meta["data_dir"].as_str().unwrap_or(""));
            let _ = std::fs::create_dir_all(data_dir);

            // Antigravity 共用一份档案、换号靠写 Windows 登录凭据，既没有 swap 目录也没有
            // swap 记录。卡片判定「本机登录中」时前端只给「打开窗口」，这里若还按 swap 记录
            // 判多开，就变成"明明登着这个号却连窗口都打不开"（2026-11-04 实测）。改按真实登录判。
            if app_id == crate::antigravity::APP {
                // 直接读凭据，不走 machine::current 的缓存——缓存里可能还留着旧的空账号。
                let m = crate::antigravity::machine_state();
                let uid = m["user_id"].as_str().unwrap_or("").trim().to_string();
                let own = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
                if uid.is_empty() || own.is_empty() || !uid.eq_ignore_ascii_case(&own) {
                    return err(format!(
                        "现在登录的是 {}，不是「{}」。先在登录管理里切到该账号，再打开窗口。",
                        if uid.is_empty() { "其它账号" } else { uid.as_str() },
                        name
                    ));
                }
                return match crate::antigravity::launch_app() {
                    Ok(_) => ok(format!("已打开 {}", app.name)),
                    Err(e) => err(format!("启动失败：{}", e)),
                };
            }

            // 已知不能多开、而且现在挂着的不是这个账号：点「启动」没有任何意义——
            // 独立数据目录不生效（Qoder 0.4.x 直接忽略 --user-data-dir），
            // 结果只会是等 8 秒再报"转交给了已开窗口"。当场说清该走换号。
            if app.kind == "electron"
                && !crate::state::isolatable(app_id)
                && reg::swaps_of(&reg::load_config())
                    .get(app_id)
                    .and_then(|v| v["instance"].as_str())
                    != Some(name)
            {
                return err(format!(
                    "{} 不能多开：它只认自己的默认档案目录，给子进程加独立目录不生效。\n\
                     要打开「{}」这个账号，先点「设为当前」换号（零额外空间、随时还原），再启动。",
                    app.name, name
                ));
            }

            // Chromium PWA 壳（ChatGPT 桌面版）：不同 --user-data-dir ＝ 不同实例，
            // 实测能与已在跑的实例并存。子进程命令行里都带这个目录，所以照样能按目录认领。
            if app.kind == "pwa" {
                if let Err(e) = procs::launch_pwa(&exe, data_dir) {
                    return err(format!("启动失败：{e}"));
                }
                let cands =
                    reg::account_candidates(app_id, &meta, &reg::swaps_of(&reg::load_config()));
                let mut verified = false;
                for _ in 0..6 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if !procs::instance_pids(&app, &cands, &procs::snapshot_fresh()).is_empty() {
                        verified = true;
                        break;
                    }
                }
                return if verified {
                    ok(format!("已启动 {}「{}」", app.name, name))
                } else {
                    ok(format!("已启动 {}「{}」，窗口还在起", app.name, name))
                };
            }

            if app.kind == "electron" {
                // 防串号：实例目录里的产品标识须与本 Agent 同族，否则官方客户端自检报错
                if app_id.starts_with("qoder") {
                    let st_file = data_dir.join(".qoder-app-status.json");
                    if let Ok(s) = std::fs::read_to_string(&st_file) {
                        if let Ok(v) = serde_json::from_str::<Value>(&s) {
                            // 官方写的是 "qoder" / "qodercn"（没有连字符），别拿 app id 直接比
                            let norm = |s: &str| s.to_lowercase().replace(['-', '_'], "");
                            let prod = v["product"].as_str().unwrap_or("").to_string();
                            let want = if app_id.starts_with("qoder-cn") { "qodercn" } else { "qoder" };
                            if !prod.is_empty() && norm(&prod) != want {
                                return err(format!(
                                    "实例目录身份是 {}，与 {} 不符，混用会触发官方自检报错，请删除该实例重建",
                                    prod, app.name
                                ));
                            }
                        }
                    }
                }
                match procs::launch_electron(&exe, data_dir, &workdir) {
                    Err(e) => err(format!("启动失败：{}", e)),
                    Ok(_) => {
                        // 关键校验：真的出现「带本实例目录」的进程才算多开成功。
                        // 很多产品（如 Qoder 系）会把第二次启动转交给已开窗口后自己退出，
                        // 参数被丢弃，此时必须如实说明并引导改用换号，而不是假报"已启动"。
                        let mut verified = false;
                        let cands = reg::account_candidates(
                            app_id,
                            &meta,
                            &reg::swaps_of(&reg::load_config()),
                        );
                        for _ in 0..14 {
                            std::thread::sleep(std::time::Duration::from_millis(600));
                            let snap = procs::snapshot_fresh();
                            if !procs::instance_pids(&app, &cands, &snap).is_empty() {
                                verified = true;
                                break;
                            }
                        }
                        if verified {
                            ok(format!("已启动 {}「{}」，请在窗口内登录该账号", app.name, name))
                        } else {
                            state::mark_not_isolatable(app_id);
                            err(format!(
                                "{} 把这次启动转交给了已开着的窗口，独立数据目录没有生效——\
                                 该产品不支持同时多开。要使用不同账号请用「设为当前」换号（一次一个账号，零额外空间）。",
                                app.name
                            ))
                        }
                    }
                }
            } else {
                match procs::launch_cli(&app, &exe, data_dir, &workdir) {
                    Ok(pid) => {
                        let mut m = meta.clone();
                        m["pid"] = json!(pid);
                        m["pid_started"] = json!(procs::snapshot_fresh().get(&pid).map(|p|p.started));
                        reg::save_instance(app_id, &m);
                        ok(format!(
                            "已在新终端启动 {}「{}」（{}，PID {}）",
                            app.name, name, app.env, pid
                        ))
                    }
                    Err(e) => err(format!("启动失败：{}", e)),
                }
            }
        }

        "launch_app" => {
            let exe = match reg::resolve_exe(&app) {
                Some(e) => e,
                None => return err(format!("未找到 {} 可执行文件", app.name)),
            };
            let r = procs::launch_default_app(&app, &exe).map(|_| ());
            match r {
                Ok(_) if reg::registered_app_id(app_id).is_some() => ok(format!("已打开 {}", app.name)),
                Ok(_) if app.id.starts_with("auto-inventory-") => ok(format!(
                    "已打开 {}（仅启动原程序入口，账号隔离与积分能力尚未适配）", app.name)),
                Ok(_) if app.kind == "plain" => ok(format!(
                    "已打开 {}（该程序不支持独立数据目录，多开无效）", app.name)),
                Ok(_) => ok(format!("已打开 {}", app.name)),
                Err(e) => err(format!("启动失败：{}", e)),
            }
        }

        // 点开看过一次 → 摘掉侧栏的「新」标记（静默动作，不弹 toast）
        "mark_seen" => {
            reg::mark_seen(app_id);
            ok("已看过")
        }

        "focus_window" => {
            if app.kind == "cli" {
                return err("CLI 实例没有可唤起的桌面窗口");
            }
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let snap = procs::snapshot_fresh();
            let (pids, _) = state::resolve_instance_pids(&app, name, &meta, &snap);
            if pids.is_empty() {
                return err("该实例没有运行中的窗口");
            }
            if procs::focus_visible_window(&pids) {
                ok(format!("已将「{}」窗口唤到前台", name))
            } else {
                err("未找到可唤起的可见窗口（可能已最小化到托盘或刚关闭）")
            }
        }

        "kill" => {
            if app.kind == "cli" {
                let pid = meta
                    .as_ref()
                    .and_then(|m| m["pid"].as_u64())
                    .unwrap_or(0) as u32;
                let snap = procs::snapshot_fresh();
                if meta.as_ref().is_some_and(|m| procs::cli_running(m, &snap)) {
                    procs::kill_pids(&[pid]);
                    return ok(format!("已结束 PID {}", pid));
                }
                return err("该 CLI 实例未在运行");
            }
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let snap = procs::snapshot_fresh();
            // 与 state.rs 的「运行中」判定共用同一套口径（含共享档案、plain、PWA 与 junction 换号），
            // 避免卡片显示运行中却提示“没有运行中的窗口”。
            let (pids, program_level) = state::resolve_instance_pids(&app, name, &meta, &snap);
            if pids.is_empty() {
                return err("该实例没有运行中的窗口（整个程序级结束请用进程表「结束全部」）");
            }
            procs::kill_pids(&pids);
            ok(if program_level {
                format!(
                    "已结束「{}」的 {} 个进程——该程序不能多开，这是整个程序的进程树",
                    name,
                    pids.len()
                )
            } else {
                format!(
                    "已结束「{}」的 {} 个窗口进程，不影响其他实例",
                    name,
                    pids.len()
                )
            })
        }

        "delete" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let data_dir = Path::new(meta["data_dir"].as_str().unwrap_or(""));
            let device_key = meta["qoder_card_id"].as_str().unwrap_or("");
            if crate::qoder_account::supports(app_id) && !device_key.is_empty() && !secrets::available() {
                return err("请先解锁保管箱，以便随卡清除这张卡的设备授权。");
            }
            // 只删驾驶舱自己落盘范围内的目录：账号目录在 instances/ 下，归位或迁移之后
            // 留底会落在数据根的 backups/ 下，那种卡也得能删掉，不然成了删不掉的僵尸记录。
            // 数据根之外一律拒绝，防手改 config 后越界删盘。
            if data_dir.parent() != Some(reg::instances_dir(app_id).as_path()) {
                if reg::is_in_place(app_id, data_dir) {
                    return err(format!(
                        "「{}」是原地账号：数据就在这个程序的默认档案位置 {}，\
                         删它等于把这个程序的本机档案整个清掉。要去登录请直接在程序里操作。",
                        name,
                        data_dir.display()
                    ));
                }
                if !data_dir.starts_with(reg::base_dir()) {
                    return err("实例数据目录路径异常，已拒绝删除");
                }
            }
            // 「这个账号正被挂成默认档案」以磁盘上的 junction 为准，不看 config 的换号记录。
            // 记录一旦脱节（手删过目录、换号中途失败），照记录放行就会把默认档案删成断链：
            // Qoder 国际版就这么坏过一次——账号删了，com.qoder.app.stable 还指着它，
            // 程序报「无法创建或写入本地数据目录」，开始菜单图标也变白纸。
            let bound = reg::is_bound_to(app_id, data_dir);
            let rec = reg::swaps_of(&reg::load_config())
                .get(app_id)
                .and_then(|s| s["instance"].as_str())
                .unwrap_or("")
                .to_string();
            if bound {
                let (o, m) = swap::swap_clear(app_id);
                if !o {
                    return err(format!(
                        "这个账号现在是 {} 的默认档案，得先还原默认才能删。\n还原没做成：{}",
                        app.name, m
                    ));
                }
            } else if rec == name {
                // 记录说它是当前账号、磁盘上却没挂着它：记录是脏的，顺手纠正，
                // 否则下次换号会以为"已经是它"而不去修那个坏链接。
                let mut cfg = reg::load_config();
                reg::set_swap(&mut cfg, app_id, None);
                reg::save_config(&cfg);
            }
            // 接管（adopt）进来的账号里那份数据是**从默认档案搬过来的唯一一份**，
            // 删掉就真没了。所以默认先打一个 zip 备份再删；想跳过就显式传 backup:false。
            let want_backup = payload.get("backup").and_then(|v| v.as_bool()).unwrap_or(true);
            let mut bk_note = String::new();
            if want_backup {
                // 只有"这个账号自己正在跑"才拦：备份要读它的文件，读到写一半的会打出坏档。
                // 按整个产品判会把无关窗口算进来——你正在用 A 号聊天，就不许删从没开过的 B 号。
                let cands = reg::account_candidates(app_id, &meta, &reg::swaps_of(&reg::load_config()));
                let busy = procs::instance_pids(&app, &cands, &procs::snapshot_fresh());
                if !busy.is_empty() {
                    return err(format!(
                        "「{}」这个账号自己正开着（{} 个进程），先关掉它的窗口再删。\n\
                         其它账号开着不影响，这次删的是这个账号的档案。",
                        name,
                        busy.len()
                    ));
                }
                let (bo, bm) = space::backup(app_id, name);
                if !bo {
                    return err(format!(
                        "删除前先备份失败了：{bm}\n\
                         没删任何东西。想不要备份直接删，就再点一次「删除」并选「不备份直接删」。"
                    ));
                }
                bk_note = format!("\n（删除前已自动备份：{bm}）");
            }
            let _ = std::fs::remove_dir_all(data_dir);
            if let Some(f) = meta["_file"].as_str() {
                let _ = std::fs::remove_file(f);
            }
            if crate::qoder_account::supports(app_id) && !device_key.is_empty() {
                if reg::find_instance(app_id,name).is_some(){return err("账号记录删除失败，已保留授权");}
                if let Err(e)=crate::qoder_account::discard_secret(app_id,device_key){return err(e);}
            }
            // 兜底：万一上面判断被绕过（例如账号目录刚被别处改名），删完发现默认入口
            // 成了断链，就地摘掉这个链接。留着它，程序连"新建一份档案"的机会都没有。
            let healed = swap::repair_dangling(app_id);
            ok(format!(
                "已删除实例「{}」{}{}",
                name,
                bk_note,
                if healed {
                    "\n（顺带发现该程序的默认档案入口是个断链，已摘掉；下次打开会新建一份干净档案）"
                } else {
                    ""
                }
            ))
        }

        "rename_instance" => {
            let (o, m) = space::rename_instance(app_id, name, payload["to"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "raccoon_audit" if app_id == "raccoon" => {
            let Some(m) = meta else { return err("账号卡已不存在") };
            match crate::local_quota::raccoon_audit(&m, payload) {
                Ok(v) => v,
                Err(e) => err(e),
            }
        }

        // 积分包编辑：改名 / 补截止日 / 备注（写 ~/.agent-cockpit/expiry.json）。
        // 只在本机生效，厂商读数一个字节不动；读得到真日期的地方也不覆盖（见 expiry.rs）。
        "quota_pack_save" => {
            if meta.is_none() {
                return err("先选中账号，再改它的积分包");
            }
            let key = payload["key"].as_str().unwrap_or("");
            let label = payload["label"].as_str().unwrap_or("");
            let date = payload["date"].as_str().unwrap_or("");
            let note = payload["note"].as_str().unwrap_or("");
            match crate::expiry::upsert(app_id, name, key, label, date, note) {
                Ok(()) => ok(if label.trim().is_empty() && date.trim().is_empty() && note.trim().is_empty() {
                    "已恢复成厂商原样".to_string()
                } else {
                    format!("已保存「{}」的修改（只在本机生效）", if label.trim().is_empty() { key.trim() } else { label.trim() })
                }),
                Err(e) => err(e),
            }
        }

        // 手工加一个包 / 改一个包 / 删一个包。id 为空＝新增。
        "quota_pack_custom" => {
            if meta.is_none() {
                return err("先选中账号，再加积分包");
            }
            let del = payload["delete"].as_bool().unwrap_or(false);
            match crate::expiry::custom(
                app_id,
                name,
                payload["id"].as_str().unwrap_or(""),
                payload["label"].as_str().unwrap_or(""),
                payload["total"].as_str().unwrap_or(""),
                payload["left"].as_str().unwrap_or(""),
                payload["date"].as_str().unwrap_or(""),
                payload["note"].as_str().unwrap_or(""),
                del,
            ) {
                Ok(id) => ok(if del {
                    format!("已删掉这个自己加的包（{id}）")
                } else {
                    format!("已保存「{}」", payload["label"].as_str().unwrap_or("").trim())
                }),
                Err(e) => err(e),
            }
        }

        // 本机这份档案换登成另一个号了：把这张卡改绑到当前登录的号，而不是再建一张重复卡。
        // 账号名与 userId 一律以后端现读的为准，界面只负责说"我要改绑"。
        "rebind_instance" => {
            if crate::qoder_account::supports(app_id) {
                return err("请在这张卡的账号设置中使用浏览器授权确认身份");
            }
            let _meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let l = crate::machine::refresh_now(app_id);
            if l["ok"].as_bool() != Some(true) {
                return err(format!(
                    "读不到本机现在登的是谁：{}",
                    l["err"].as_str().unwrap_or("未知原因")
                ));
            }
            let acct = l["account"].as_str().unwrap_or("").trim().to_string();
            let want = payload["to"].as_str().unwrap_or("").trim().to_string();
            let want = if want.is_empty() { acct.clone() } else { want };
            let mut note = String::new();
            if !want.is_empty() && want != name {
                let (o, m) = space::rename_instance(app_id, name, &want);
                if !o { return err(format!("改名失败：{m}")); }
                note = format!("卡片同时改名成「{}」。", want);
            }
            let cur = reg::find_instance(app_id, if want.is_empty() { name } else { &want });
            let mut m = match cur {
                Some(x) => x.clone(),
                None => return err("改绑中途找不到这张卡了，请刷新后重试"),
            };
            m["quota_user_id"] = l["user_id"].clone();
            m["quota_account"] = json!(acct);
            m["quota_plan"] = l["user_type"].clone();
            m["quota_source"] = l["source"].clone();
            m["quota_live_error"] = l["live_error"].clone();
            m["credits_left"] = l["left"].clone();
            m["credits_total"] = l["total"].clone();
            // 同一条守卫：改绑只是把这张卡对到当前登录的号上，不该顺手把更细的逐笔明细压平。
            // 本机这份读数只有汇总数时留着原来的明细，只把"明细比汇总旧"标出来。
            let inc = crate::local_quota::detail_rank(&[], &l["portions"].as_array().cloned().unwrap_or_default());
            if crate::local_quota::stored_rank(&m) > inc {
                m["quota_detail_stale"] = json!(true);
            } else {
                m["credits"] = l["portions"].clone();
                m["quota_detail_stale"] = json!(false);
                m["quota_detail_source"] = l["source"].clone();
                m["quota_detail_at"] = l["at"].clone();
            }
            m["quota_auth_from"] = l["auth_from"].clone();
            if let Some(e) = l["expires_on"].as_str().filter(|s| !s.is_empty()) {
                m["expires_on"] = json!(e);
            }
            m["quota_fetched_at"] = json!(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0));
            let label = m["name"].as_str().unwrap_or("").to_string();
            reg::save_instance(app_id, &m);
            ok(format!(
                "这张卡已改绑到本机当前登录的「{}」（{}），额度按当前读数重写。{}",
                label,
                if m["quota_plan"].as_str().unwrap_or("").is_empty() {
                    "套餐未给出".to_string()
                } else {
                    format!("套餐 {}", m["quota_plan"].as_str().unwrap_or(""))
                },
                note
            ))
        }

        "backup" => {
            let (o, m) = space::backup(app_id, name);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "restore" => {
            let (o, m) = space::restore(app_id, name);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "claude_desktop_open_data" => {
            if app_id != "claude-desktop" {
                return err("请选择 Claude 桌面版");
            }
            match procs::open_native_data_dir(app_id) {
                Ok(()) => ok("已打开 Claude 资料目录"),
                Err(message) => err(message),
            }
        }

        "open_dir" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let (o, m) = space::open_dir(meta["data_dir"].as_str().unwrap_or(""));
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "save_meta" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let mut m = meta.clone();
            let obj = m.as_object_mut().unwrap();
            for key in [
                "workdir",
                "expires_on",
                "token",
                "quota_url",
                "quota_headers",
                "quota_path",
                "quota_adapter",
            ] {
                if let Some(v) = payload.get(key) {
                    obj.insert(key.into(), json!(v.as_str().unwrap_or("")));
                }
            }
            for key in ["credits_total", "credits_left"] {
                if let Some(v) = payload.get(key) {
                    obj.insert(key.into(), match num_of(v) {
                        Some(n) => json!(n),
                        None => Value::Null,
                    });
                }
            }
            // 多笔积分：截图识别 / 向导登记走这里（界面上已经没有手填入口了）。
            // 一旦显式写了逐笔，就把 agenthub 那套分组与逐笔明细清掉——留着上一次的分组，
            // 界面会拿旧分组当现值显示，新登记的那几笔反而看不见。
            if let Some(cr) = payload.get("credits") {
                let arr = cr.as_array().cloned().unwrap_or_default();
                let mut clean: Vec<Value> = Vec::new();
                for c in arr {
                    let label = c["label"].as_str().unwrap_or("").trim().to_string();
                    let left = num_of(&c["left"]);
                    if label.is_empty() && left.is_none() {
                        continue;
                    }
                    clean.push(json!({
                        "label": label,
                        "left": left,
                        "total": num_of(&c["total"]),
                        "category": c["category"].as_str().unwrap_or("").trim().to_string(),
                        "unit": c["unit"].as_str().unwrap_or("credits").trim().to_string(),
                        "expires_on": c["expires_on"].as_str().unwrap_or("").trim().to_string(),
                        "note": c["note"].as_str().unwrap_or("").trim().to_string(),
                    }));
                }
                obj.remove("quota_groups");
                if clean.is_empty() {
                    obj.remove("credits");
                } else {
                    obj.insert("credits".into(), json!(clean));
                }
            }
            reg::save_instance(app_id, &m);
            ok("已保存")
        }

        "fetch_quota" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let (left, total, e) = fetch_quota(&meta);
            if let Some(e) = e {
                return err(e);
            }
            let mut m = meta.clone();
            m["credits_left"] = json!(left);
            if total.is_some() {
                m["credits_total"] = json!(total);
            }
            m["quota_fetched_at"] = json!(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0));
            reg::save_instance(app_id, &m);
            match (left, total) {
                (Some(l), Some(t)) => ok(format!("已更新剩余：{} / 总额 {}", gfmt(l), gfmt(t))),
                (Some(l), None) => ok(format!("已更新剩余：{}", gfmt(l))),
                _ => ok("已更新"),
            }
        }

        "pull_local" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let store = match crate::local_quota::store_for(app_id) {
                Some(s) => s,
                // 清单从 LOCAL_STORES 现拼：写死名字表是第二份真值，加一家忘一家（这次就过期了）
                None => {
                    // OpenCode 是例外中的例外：不是"没登记通道"，是这台机器上压根没有
                    // 账号可读——~/.local/share/opencode/opencode.db 的 account 三表实测 0 行
                    // （从未登录过官方账号），厂商也没有任何余额接口。 generic 的"没登记通道"
                    // 会把这话说成"以后再支持"，那是空头支票，照实说。
                    if app_id == "opencode" {
                        return err(
                            "OpenCode 在这台机器上没有账号可读：它的账号表实测 0 行（没登录过），\
                             厂商也没有余额接口。登录态读不到不是你操作错了——先用它在官网/客户端\
                             登录一次，再回来读。",
                        );
                    }
                    return err(format!(
                        "这个程序还没有本机直读通道（目前只支持：{}）",
                        crate::local_quota::locally_readable_names()
                    ));
                }
            };
            // 读这个账号自己的档案目录（换号产品每个账号的数据就在自己的 data_dir 里）。
            // Qoder 系例外：登录态存在 %APPDATA%\QoderCN，实例目录空着时按目录读只会报"没登录过"，
            // 这时回落读本机当前登录，由下面的 userId 校验决定能不能写进这张卡。
            let data_dir = meta["data_dir"].as_str().unwrap_or("").to_string();
            let from_default = !matches!(store, "workbuddy" | "workbuddy-intl" | "trae-cn")
                && crate::local_quota::falls_back_to_default(store, &data_dir);
            let q = match crate::local_quota::fetch_for_instance(store, app_id, &meta) {
                Ok(q) => q,
                Err(e) => return err(e),
            };
            // Trae CN 按卡读（独立窗口/卡存登录态/默认档案仅 uid 匹配），读回来的
            // 一定是这张卡自己的号——不走下面那套"本机登着谁"的串号改绑弹窗。
            if store == "trae-cn" {
                let fresh = crate::local_quota::apply(&meta, &q);
                reg::save_instance(app_id, &fresh);
                let seat_note = q.groups.iter()
                    .find(|g| g["unit"].as_str() == Some("CNY"))
                    .map(|g| format!("\n席位额度：剩 ¥{} / ¥{}（{}重置）",
                        gfmt_opt(g["left"].as_f64()), gfmt_opt(g["total"].as_f64()),
                        g["items"][0]["expires_on"].as_str().unwrap_or("")))
                    .unwrap_or_default();
                return ok(format!(
                    "读到「{}」：剩 {} / {} {}，到期 {}{}\n来源：这张卡自己的登录态（与本机此刻登着谁无关）",
                    q.account, gfmt_opt(q.left), gfmt_opt(q.total), q.unit(),
                    if q.expires_on.is_empty() { "未给出" } else { &q.expires_on },
                    seat_note));
            }
            // 只统计"已用"的产品：读的是这个账号自己档案目录里的那份库（换号产品各账号各一份），
            // 记累计消耗，不动手填的剩余额度
            if q.is_usage_only() {
                let fresh = crate::local_quota::apply(&meta, &q);
                reg::save_instance(app_id, &fresh);
                return ok(format!(
                    "这个账号的档案累计已用 {} credits（{} 个会话，最近活跃 {}）。\n\
                     WorkBuddy 的余额要官网接口才能查、本地没有凭据，剩余额度仍按你手填的为准。",
                    gfmt(q.used),
                    q.sessions,
                    if q.last_active.is_empty() { "未知" } else { &q.last_active }
                ));
            }
            // 防串号：Qoder 这类单实例产品靠 junction 换号，本机登录态随时可能是别的号。
            // 第一次读把 userId 绑死在这个账号档案上，之后每次比对，不一致就不写。
            let bound = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
            let bound_name = meta["quota_account"].as_str().unwrap_or("").to_string();
            let force = payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            // force 改绑也不许造出双卡同号：目标 uid 被别的卡占着时硬拒，
            // 否则两张卡显示同一份余额，串号从 force 这个后门回来（11-25 双账号陷阱）
            if force && !bound.is_empty() && bound != q.user_id {
                if let Some(other) = rebind_target_taken(&reg::load_instances(app_id), name, &q.user_id) {
                    return err(format!(
                        "本机登录的「{}」已经绑在「{}」上，「{}」不能改绑过去——两张卡会显示同一份余额。\n\
                         这张卡要读自己的余额：点「刷新额度」，在弹出的官网登录窗口里登它自己的号。",
                        q.account, other, name));
                }
            }
            if !bound.is_empty() && bound != q.user_id && !force {
                // 产品名从 registry 现取（照 locally_readable_names 的规矩，不写第二份真值）：
                // 早先这句写死"本机 Qoder"，MiMo/Antigravity/Coze 这些同样整机一份的产品
                // 中招时会指着别家的名字说话
                let app_name = reg::app_def(app_id)
                    .map(|a| a.name.to_string())
                    .unwrap_or_else(|| "这个程序".to_string());
                return json!({
                    "ok": false, "mismatch": true,
                    "msg": format!(
                        "本机{}现在登的是「{}」，而这个档案绑的是「{}」。\n\
                         换号模式下这说明当前挂着的不是这个账号——要么先去驾驶舱把它换成号，\
                         要么确认这台机器上这个号就是这个档案。",
                        app_name,
                        q.account, if bound_name.is_empty() { &q.user_id } else { &bound_name }),
                    "found": {
                        "account": q.account, "user_id": q.user_id,
                        "left": q.left, "total": q.total, "expires_on": q.expires_on,
                    },
                });
            }
            // 一个登录态只能绑一个档案：绑到两个上，两个账号会显示同一份余额，
            // 看起来就是"串号又回来了"。首绑时先查同程序的其它档案有没有占着这个 userId。
            if bound.is_empty() && !force {
                let taken = reg::load_instances(app_id).into_iter().find(|other| {
                    other["name"].as_str().unwrap_or("") != name
                        && other["quota_user_id"].as_str().unwrap_or("") == q.user_id
                });
                if let Some(other) = taken {
                    return json!({
                        "ok": false, "already_bound": true,
                        "msg": format!(
                            "本机当前登录的「{}」已经绑在「{}」上了。\n\
                             再绑到「{}」会让两个账号显示同一份余额。\n\
                             要么先在驾驶舱把这个档案换成号再回来读，要么确认它们本来就是同一个号。",
                            q.account, other["name"].as_str().unwrap_or("?"), name),
                        "found": {
                            "account": q.account, "user_id": q.user_id,
                            "left": q.left, "total": q.total, "expires_on": q.expires_on,
                        },
                    });
                }
            }
            let first_bind = bound.is_empty();
            let fresh = crate::local_quota::apply(&meta, &q);
            if let Err(e) = reg::save_instance_checked(app_id, &fresh) { return err(e); }
            // 名字还是「账号N」这种自动占位符时，把读到的用户名提为账号名：
            // 多账号一眼能对上号，省掉事后手动改名
            let acct = q.account.trim().to_string();
            let placeholder = name
                .strip_prefix("账号")
                .map(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false);
            let usable = !acct.is_empty()
                && acct.chars().count() <= 40
                && acct
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | ' '));
            // 这张卡是不是"本机这份档案"的认领者。是的话它的名字就该跟着现在登录的号走——
            // 单窗口换号的产品只有一份档案，卡片记的就是"这份档案此刻登的是谁"，
            // 人在客户端里换了号，卡片还叫旧名字就是错的（她手动改过一次就是这个感受）
            let bound_here = reg::bound_instance_name(app_id).as_deref() == Some(name);
            let taken = reg::load_instances(app_id)
                .iter()
                .any(|o| o["name"].as_str().unwrap_or("") == acct.as_str() && acct != name);
            let mut renamed = String::new();
            let mut rename_note = String::new();
            // 名字已经等于读到的账号时压根不该走这一步——否则 rename_instance 原地改名会成功，
            // 于是弹一条「账号名已从「demo_account_intl」改成「demo_account_intl」」的废话（她 10-14 抓到）
            let follows_vendor = meta["name_customized"].as_bool() != Some(true)
                && (placeholder || bound_here || meta["auto_account_name"].as_str() == Some(name));
            if acct != name && usable && !taken && follows_vendor {
                let (o, m) = space::rename_instance_auto(app_id, name, &acct);
                if o {
                    renamed = acct.clone();
                } else {
                    rename_note = format!("\n（没自动改名：{}）", m);
                }
            } else if taken && (placeholder || bound_here) {
                rename_note = format!("\n（没改名：已经有一张卡叫「{}」了）", acct);
            } else if placeholder && !acct.is_empty() && !usable {
                rename_note = "\n（用户名含不适合当目录名的字符，没自动改名）".to_string();
            }
            let mut msg = if q.is_account_only() {
                // 只认到账号、没有余额数字的店（MiMo/Antigravity/Coze）：别说"剩 未给出 / 未给出"，
                // 那是把"厂商根本没有余额"演示成"没读到"。agenthub 给的那句为什么照原样带上。
                let why = if q.live_error.trim().is_empty() {
                    "厂商没有可调的余额接口".to_string()
                } else {
                    q.live_error.clone()
                };
                format!(
                    "读到「{}」{}：只认到了登录身份，额度读不到——{}",
                    q.account,
                    if q.user_type.is_empty() { String::new() } else { format!("（{}）", q.user_type) },
                    why
                )
            } else {
                format!(
                    "读到「{}」{}：剩 {} / {} {}，到期 {}",
                    q.account,
                    if q.user_type.is_empty() { String::new() } else { format!("（{}）", q.user_type) },
                    gfmt_opt(q.left),
                    gfmt_opt(q.total),
                    q.unit(),
                    if q.expires_on.is_empty() { "未给出" } else { &q.expires_on }
                )
            };
            if q.exceeded {
                msg.push_str(" · 已标记超额");
            }
            if from_default {
                // 这句容易被读成"登录数据丢了"。事实是：这类程序（WorkBuddy 等共用档案型）
                // 本来就只有整机一份登录态，实例目录里不会有第二份——读整机当前登着的号就是
                // 设计如此。说清"这是正常的"，别让用户以为自己号掉了。
                msg.push_str("\n来源：整机当前登录的档案（这个程序的几个账号共用一份档案，读的是当前登着的号，就是设计如此）");
            }
            // 服务端没读成、只剩旧缓存：必须说清"这不是实时数"，否则用户会拿 8 月的余额做判断
            let stale_hint = q.stale_hint();
            if !stale_hint.is_empty() {
                msg = format!("⚠ {}\n{}", stale_hint, msg);
            }
            if first_bind {
                msg.push_str(&format!(" · 已把 userId {}… 绑定为本账号", q.user_id.chars().take(8).collect::<String>()));
            }
            if !renamed.is_empty() {
                msg.push_str(&format!("\n账号名已从「{}」改成「{}」", name, renamed));
            }
            msg.push_str(&rename_note);
            json!({
                "ok": true, "msg": msg, "renamed": renamed,
                // 让前端也能标出来源，而不仅仅是弹一条消息
                "source": q.source, "stale": q.is_stale(), "live_error": q.live_error,
            })
        }

        // 卡片上那一颗「↻ 刷新额度」= 一次把这个号的用量、每一个积分包、各自的到期时间全读回来。
        // 官网那一层三样都有（逐包自带到期时间，还带每日消耗热力图），所以能走官网就走官网；
        // 只有它读不到时才退回本机/服务端汇总——那条本来只给两个总数，缺了哪一层要当场说清楚，
        // 不能让她以为"刷新了还没明细"是厂商没数。
        "quota_refresh" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            if !crate::webquota::supports(app_id) {
                return run_action("pull_local", app_id, name, payload, st);
            }
            let d = crate::webquota::fetch(app_id, &meta);
            if d["ok"].as_bool() == Some(true) {
                let uid = d["user_id"].as_str().unwrap_or("").trim().to_string();
                let bound = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
                let card_acct = meta["quota_account"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(name)
                    .to_string();
                if !bound.is_empty() && !uid.is_empty() && bound != uid {
                    return json!({
                        "ok": false, "wrong_account": true, "app": app_id, "name": name,
                        "card_account": card_acct,
                        "found_account": d["account"].as_str().unwrap_or(&uid),
                        "msg": format!(
                            "「{}」自己的官网窗口里登的是「{}」，不是这张卡绑的号。\n\
                             在那个窗口里退出登录、再登「{}」的官网账号，回来点一次刷新就补齐。\n\
                             这次没写进卡片：把别人的余额记到这张卡上就是串号。",
                            card_acct,
                            d["account"].as_str().unwrap_or("?"),
                            card_acct),
                    });
                }
                let fresh = crate::webquota::apply(&meta, &d);
                reg::save_instance(app_id, &fresh);
                return json!({ "ok": true, "msg": web_quota_msg(&d), "source": "web" });
            }
            let why = d["msg"].as_str().unwrap_or("官网读不到").to_string();
            let need_login = d["need_login"].as_bool().unwrap_or(false);
            let mut v = run_action("pull_local", app_id, name, payload, st);
            // 官网登录态掉了就该去登录，跟本机此刻登着谁无关：降级读出的串号噪音
            // 不上抛，改走前端 need_login 分支（开这个号自己的登录窗口）
            if login_gap_overrides_mismatch(&v, need_login) {
                return json!({
                    "ok": false, "need_login": true, "detail_error": why,
                    "msg": format!("「{}」的官网登录态读不到：{}", name, why),
                });
            }
            if v["ok"].as_bool() == Some(true) {
                // 只报"缺了哪一层、为什么"。该点哪个按钮归界面说——后端文案里点按钮名，
                // 界面一改按钮就叫不上了（这条规矩是 10-12 那回"提示指着一个不存在的按钮"定下的）
                v["msg"] = json!(format!(
                    "{}\n\n这一轮的逐包额度和各自的到期时间没读到：{}",
                    v["msg"].as_str().unwrap_or(""),
                    why
                ));
                // 把"官网这次为什么没读成"留在卡上（读成时由 webquota::apply 清空）。
                // 不记的话卡片只剩一句"明细是某天读的"，用户既不知道这次为什么没补上，
                // 也不知道该去哪个窗口重新登一次——"读取不出来"就卡在这一步没法自救。
                // 必须在 pull_local **之后**写：pull_local 用的是进这个动作时抓的那份 meta，
                // 先写会被它原样盖回去。
                if let Some(mut m) = reg::find_instance(app_id, name) {
                    m["quota_web_error"] = json!(why.clone());
                    reg::save_instance(app_id, &m);
                }
            }
            v["need_login"] = json!(need_login);
            v["detail_error"] = json!(why);
            v
        }

        "fetch_usage" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            // 逐笔按天的序列单独算：Codex / Claude Code 的本机会话日志带时间戳，
            // 聚得出"哪天用了多少"——热力图与波形图就靠它。读不到就不写这个字段，
            // 前端整块不画，不摆空图。
            let mut m = meta.clone();
            let mut what;
            match crate::usage::compute(app_id, meta["data_dir"].as_str().unwrap_or("")) {
                Some(u) => {
                    m["usage"] = u.clone();
                    m["usage_fetched_at"] = json!(std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0));
                    what = format!(
                        "已汇总本地用量：入 {} / 出 {} / 共 {} tokens（{} 个会话）",
                        gfmt(u["input"].as_f64().unwrap_or(0.0)),
                        gfmt(u["output"].as_f64().unwrap_or(0.0)),
                        gfmt(u["total"].as_f64().unwrap_or(0.0)),
                        u["files"].as_i64().unwrap_or(0),
                    );
                }
                None => what = "没有可统计的本地会话总量".to_string(),
            }
            match crate::usage::compute_trend(app_id, meta["data_dir"].as_str().unwrap_or("")) {
                Some(t) => {
                    m["quota_trend"] = t.clone();
                    let n = t["days"].as_array().map(|a| a.len()).unwrap_or(0);
                    what += &format!("；按天序列 {} 天（波形图 / 热力图已更新）", n);
                }
                // 读不到就不动这个字段：上一轮的序列继续有效，别用 null 把历史抹了
                None => what += "；按天序列读不到（这个产品的日志没记逐笔时间）",
            }
            reg::save_instance(app_id, &m);
            if what.starts_with("没有可统计") && !what.contains("已更新") {
                return err(format!("{}。可在用量统计页查看各 Agent 的数据覆盖情况。", what));
            }
            ok(what)
        }

        "swap_set" => {
            let o = swap::swap_set(app_id, name, payload["force"].as_bool().unwrap_or(false));
            json!({
                "ok": o.ok, "msg": o.msg,
                // 界面靠这两个布尔决定摆什么按钮，不再拿 msg 去正则匹配中文
                "noop": o.noop, "need_force": o.need_force,
            })
        }

        // 一键换号：把目标号存过的登录态放回档案位置。
        // 这条路上"关掉客户端"是**真的需要**——它只在启动时读这份文件，运行中写回去
        // 会被它自己退出时整个覆盖掉；和 swap_set 那种"根本没改文件却要求关程序"不是一回事。
        "auth_switch" => {
            if meta.is_none() {
                return err("实例不存在");
            }
            if reg::auth_pack_files(app_id).is_empty() {
                return err("这个产品的登录态格式还没登记，暂时不能一键换号");
            }
            let mv = crate::machine::current(app_id);
            if !mv["value"]["ok"].as_bool().unwrap_or(false) {
                return err(format!(
                    "还没读到本机现在登的是谁（{}），等十几秒再切——现在切过去，回不来的是当前这个号。",
                    mv["value"]["err"]
                        .as_str()
                        .or(mv["value"]["msg"].as_str())
                        .unwrap_or("读登录态要一会儿")
                ));
            }
            let cur_account = mv["value"]["account"].as_str().unwrap_or("").to_string();
            let cur_uid = mv["value"]["user_id"].as_str().unwrap_or("").to_string();
            if crate::authpack::stored(app_id, name).is_none() {
                return err(format!(
                    "「{name}」还没存过登录态，切不过去。\n\
                     请先在客户端里退出登录、登它一次——登进来驾驶舱会自动收下这份登录态（约 45 秒内），\
                     之后这个号来回切都是一键。"
                ));
            }
            // 先把当前这个号收下来，否则切过去就回不来了
            let cur_card = crate::authpack::card_for_login(app_id, &cur_account, &cur_uid);
            let captured = match &cur_card {
                Some(cn) => {
                    if let Err(e) = crate::authpack::capture(app_id, cn, &cur_account, &cur_uid) {
                        return err(format!("当前号「{cn}」的登录态没能收下来：{e}\n一个文件都没改。"));
                    }
                    cn.clone()
                }
                None => {
                    return err(format!(
                        "现在登着的「{cur_account}」还没有对应的账号卡，收了也不知道记在谁头上。\n\
                         先点「＋ 添加账号」给它建一张卡，再回来切号。"
                    ));
                }
            };
            // 结束客户端（整个程序树：这类产品本来就不能多开）。
            // Electron 退出是异步的，进程树常常还要驻留一两秒，不等干净就写会被它覆盖回去，
            // 所以这里轮询到真没了指信号再去写文件（restore 自己还会再确认一遍）。
            //
            // Trae CN 例外（2026-12-14）：它能多开，各号在自己的 `--user-data-dir` 窗口里跑。
            // 换号只该动**默认窗口**（不带 --user-data-dir 的那批进程）——把独立窗口一起杀了，
            // 用户正开着的别的号就全断了。
            let targets = |snap: &std::collections::HashMap<u32, procs::ProcInfo>| -> Vec<u32> {
                let all = procs::program_pids_app(&app, snap);
                if app_id != "traework-cn" {
                    return all;
                }
                all.into_iter()
                    .filter(|pid| snap.get(pid).is_some_and(|p| p.profile.is_none()))
                    .collect()
            };
            let mut killed = 0usize;
            let mut left: Vec<u32> = Vec::new();
            for i in 0..12 {
                left = targets(&procs::snapshot_fresh());
                killed = killed.max(left.len());
                if left.is_empty() {
                    break;
                }
                if i == 0 {
                    procs::kill_pids(&left);
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            if !left.is_empty() {
                return err(format!(
                    "{} 结束不掉（还剩 {} 个进程：PID {}），登录态没动。\n\
                     手动退出它一次再切（任务管理器按名字搜）。",
                    app.name,
                    left.len(),
                    left.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" ")
                ));
            }
            match crate::authpack::restore(app_id, name) {
                Ok(r) => {
                    // 写完必须核对**真正登进去的是谁**：写进文件的如果本身就是别人的包，
                    // 客户端重启后还是原来那个号，界面上却报"已切换"——这正是"切了没反应"的成因。
                    let wrote_uid = r["user_id"].as_str().unwrap_or("").trim().to_string();
                    let wrote_acct = r["account"].as_str().unwrap_or("").trim().to_string();
                    if let Some((live_acct, live_uid)) = crate::authpack::live_identity(app_id) {
                        if !wrote_uid.is_empty() && !live_uid.is_empty() && wrote_uid != live_uid {
                            return err(format!(
                                "登录态写进去了，但核对发现档案里登的是「{live_acct}」，不是「{name}」。\n\
                                 说明「{name}」这张卡存的包其实属于「{wrote_acct}」（早先一次误收包把它顶掉了）。\n\
                                 去客户端里退出登录、登「{name}」一次，驾驶舱会重新收下它自己的登录态；\
                                 之后来回切就正常了。"
                            ));
                        }
                    }
                    let exe = match reg::resolve_exe(&app) {
                        Some(e) => e,
                        None => {
                            return ok(format!(
                                "已切到「{name}」（登录态已写回，备份在 {}），但没找到 {} 的可执行文件，\
                                 你自己打开一次就是它了。",
                                r["backup"].as_str().unwrap_or(""),
                                app.name
                            ))
                        }
                    };
                    let back = r["backup"].as_str().unwrap_or("").to_string();
                    match procs::launch_plain(&exe) {
                        Ok(_) => {
                            crate::machine::invalidate(app_id);
                            ok(format!(
                                "已切到「{}」：收下了「{}」的登录态 → 结束客户端（{} 个进程）→ 写回目标登录态 → 重新打开。\n\
                                 原来那份备份在 {}，随时能切回来。",
                                name, captured, killed, back
                            ))
                        }
                        Err(e) => err(format!(
                            "登录态已写成「{name}」那份（备份在 {back}），但重新打开失败：{e}。\n\
                             你从开始菜单或桌面图标打开它，就是「{name}」。"
                        )),
                    }
                }
                Err(e) => err(format!(
                    "没能写回「{name}」的登录态：{e}\n\
                     客户端已经被结束了（当前号的登录态已经收进保管箱，没丢），\
                     直接重新打开它还是原来那个号。"
                )),
            }
        }

        // 从"换号前自动留的备份"里找回某个号的登录态。
        // 共用一份档案的产品上，一次误收包会把 A 的登录态顶成 B 的，A 那张卡从此
        // "存的其实是别人"，点切换写回去还是 B。备份里 A 的真身还在，解出来就认得出。
        "auth_recover" => {
            if meta.is_none() {
                return err("实例不存在");
            }
            match crate::authpack::recover_from_backups(app_id, name) {
                Ok(v) => json!({ "ok": true, "msg": v["msg"], "account": v["account"], "from": v["from"] }),
                Err(e) => err(e),
            }
        }

        "swap_clear" => {
            let (o, m) = swap::swap_clear(app_id);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        // 把早期 adopt 搬进 instances/ 的档案搬回原生位置（同盘改名，不复制）
        "rehome" => {
            let (o, m) = swap::rehome(app_id, name, payload["force"].as_bool().unwrap_or(false));
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "calc_size" => {
            let meta = match meta {
                Some(m) => m,
                None => return err("实例不存在"),
            };
            let mb = space::human_mb(space::dir_size(Path::new(
                meta["data_dir"].as_str().unwrap_or(""),
            )));
            ok(format!("「{}」占用 {} MB", name, mb))
        }

        "clean_cache" => {
            let (o, m) = space::clean_cache(app_id, name);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "hide_app" => {
            reg::set_hidden(app_id, true);
            ok("已从列表隐藏；要恢复在 设置 → 高级 → 已隐藏的程序")
        }

        "unhide_app" => {
            reg::set_hidden(app_id, false);
            ok("已恢复显示")
        }

        // 登记表里那些"官方默认路径"的产品（Antigravity / Cursor / Kiro / Windsurf …）
        // 默认只在**装了、或有账号卡**时才占侧栏一格——不然没装的机器上会多出十几条。
        // 这个开关让想看全量登记表的人把它们放出来。
        "show_uninstalled" => {
            let on = payload["on"].as_bool().unwrap_or(false);
            reg::set_show_uninstalled(on);
            ok(if on { "已显示未安装的程序" } else { "未安装的程序已收起" })
        }

        // 左侧列表手动排序：置顶 / 上移 / 下移，次序存进 settings.app_order
        "app_move" => {
            let mut ids: Vec<String> = {
                let mut l = reg::all_apps();
                reg::sort_apps(&mut l);
                l.iter().map(|a| a.id.clone()).collect()
            };
            let i = match ids.iter().position(|x| x == app_id) {
                Some(i) => i,
                None => return err("列表里没有这个程序"),
            };
            let last = ids.len().saturating_sub(1);
            let j = match payload["op"].as_str().unwrap_or("") {
                "top" => 0,
                "up" => i.saturating_sub(1),
                "down" => (i + 1).min(last),
                "bottom" => last,
                _ => return err("未知的移动方向"),
            };
            if i == j {
                return ok(if j == 0 { "已经在最上面了" } else { "已经在最下面了" });
            }
            let id = ids.remove(i);
            ids.insert(j, id);
            reg::set_app_order(&ids);
            ok("已调整顺序")
        }

        "forget_app" => {
            if reg::forget_discovered(app_id) {
                ok("已清理这条卸载记录；账号目录原样保留")
            } else {
                err("没找到这条自动发现记录")
            }
        }

        _ => err(format!("未知动作 {}", act)),
    }
}

/// 与具体产品无关的动作：API 台账、AI 识别、福利活动、本地反代、数据根、保管箱。
/// 判据是「这个分支用不用得到 AppDef / 实例 meta」——用到的一律留在 run_action，
/// 用不到的放这边，在守卫之前就走完。别图省事往 run_action 里加新动作：那边第一道
/// 门就要求"选中某个 Agent"，台账和设置页里的动作不带 app，一点就弹「未选择 Agent」
/// （这个坑踩过三次：存储页、AI 拉模型、API 台账）。
/// `ids: [{site, id}]` → Vec<(site, id)>。批量那几个动作共用。
fn ids_of(payload: &Value) -> Vec<(String, String)> {
    payload["ids"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some((
                        x["site"].as_str()?.to_string(),
                        x["id"].as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 从 action 的返回里取「这次测试到底成没成」。
/// 外层 ok 不可信：qwbridge_test / pawbridge_test 历史上把外层 ok 硬编码成 true，
/// 真结果在 result.ok 里。result 没有 ok 字段时才退回外层。
fn probe_ok(out: &Value) -> bool {
    out["result"]["ok"]
        .as_bool()
        .or_else(|| out["ok"].as_bool())
        .unwrap_or(false)
}

/// 手动「测试」的统计键，必须与 proxy_models_list 的模型 id 完全同构：`{owner}/{bare_model}`。
/// UI 传的已经是裸名（pxTestModelCard 会剔掉 Agent 前缀），这里再兜一层：
/// 万一调用方把带前缀的 id 原样传进来，不会拼成 `owner/owner/model`。
fn probe_stat_key(owner: &str, model: &str) -> Option<String> {
    let owner = owner.trim();
    let asked = model.trim();
    if owner.is_empty() || asked.is_empty() {
        return None;
    }
    let bare = asked
        .strip_prefix(owner)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(asked)
        .trim();
    if bare.is_empty() {
        return None;
    }
    Some(format!("{owner}/{bare}"))
}

/// 手动测试计入逐模型实测（与 8788 反代请求同一份 proxymodel.json、同一把锁）。
/// 成功失败都记：失败不记的话「成功率」永远 100%，统计就没意义了。
fn record_probe(out: &Value, owner: &str, model: &str) {
    if let Some(key) = probe_stat_key(owner, model) {
        crate::proxy::record_model_probe(&key, probe_ok(out));
    }
}

fn app_free(act: &str, payload: &Value, st: &AppState) -> Option<Value> {
    if let Some(result) = crate::chatgpt::action(act, payload) { return Some(result); }
    let v = match act {
        // 签到页里把某个账号卡藏起来 / 放回来（她 2026-11-12：某个号暂时不用了、也签不了到，
        // 先让它灰掉别再出现）。只改驾驶舱自己的账号卡记录——档案目录、登录包、换号备份
        // 一概不动，所以随时能原地恢复，不会丢任何一个号的登录态。
        // 放在 app_free 里（不挂"当前选中的产品"）：签到页是按行操作的，那一步没有选中态。
        "hide_account" | "unhide_account" => crate::checkin::set_account_hidden(
            payload["app"].as_str().unwrap_or(""),
            payload["store"].as_str().unwrap_or(""),
            payload["name"].as_str().unwrap_or(""),
            act == "hide_account",
        ),
        // 账号卡页的隐藏 / 恢复（她 2026-12-01）：不限按账号读的产品，藏的是账号卡本身。
        // 同样放在 app_free：账号库页操作时"当前选中的产品"就是它，但和上面那条分开，
        // 两条的语义不同（那条会拒绝整机一份登录态的产品）。
        "hide_card" | "unhide_card" => crate::checkin::set_card_hidden(
            payload["app"].as_str().unwrap_or(""),
            payload["name"].as_str().unwrap_or(""),
            act == "hide_card",
        ),
        // ===== 订阅套餐（coding plan）=====
        // 百炼 Token Plan / 龙猫 Token 资源包这类「买的是额度、不是程序」的东西。
        // 放在 app_free：这一页是全局台账，没有"当前选中的 Agent"。
        "plans_view" => json!({ "ok": true, "view": crate::plans::view() }),
        "plan_save" => {
            let (o, m, id) = crate::plans::save(&payload["item"]);
            if o { json!({ "ok": true, "msg": m, "id": id }) } else { err(m) }
        }
        "plan_delete" => {
            let (o, m) = crate::plans::remove(payload["id"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }
        // 抓一次。失败不动已有数字（见 plans.rs 文件头第 ① 条）
        "plan_fetch" => crate::plans::fetch(payload["id"].as_str().unwrap_or("")),
        // 中转站：一键接上。点一次，驾驶舱自己认框架、开登录窗、等登录、
        // 取令牌、读额度、领签到——她只要在弹出的窗口里登录一次。
        // `manual` = 用户亲手点了「登录」。只有这一种情况才允许**导航**
        // 共用登录窗；后台轮询一律 manual=false，只准读 localStorage。
        // 否则三个站同时等待时，轮询会把窗口在三个站之间反复导航，
        // 谁也登录不完（2026-12-14 用户"What 没完没了"就是这么来的）。
        "relay_setup" => crate::relay_setup::advance(
            payload["id"].as_str().unwrap_or(""),
            payload["base"].as_str().unwrap_or(""),
            payload["manual"].as_bool().unwrap_or(false),
        ),
        // 中转站：看某个站接上到哪一步了（界面轮询用）
        "relay_setup_progress" => crate::relay_setup::progress(payload["base"].as_str().unwrap_or("")),
        // 中转站：认框架（只认「路径在不在」，页面不会假装读得出状态）
        "relay_detect" => crate::relay::detect(payload["base"].as_str().unwrap_or("")),
        // 中转站：读一次签到状态（不写台账，纯查询，给编辑窗「测一下」用）
        "relay_probe" => {
            let item = payload["item"].clone();
            let id = item["id"].as_str().unwrap_or("");
            if !id.is_empty() {
                // 已存过的条目：从**台账**读那一份（令牌指针只在台账里，
                // 前端表单里没有 token_ref，拿表单直接 probe 会误报「还没填访问令牌」）。
                // 但如果用户刚在表单里改了框架/地址还没保存，就按表单那份试。
                let saved = crate::plans::get(id).unwrap_or_else(|| json!({}));
                let form_token = item["token"].as_str().unwrap_or("").trim().to_string();
                let form_base = item["source"]["url"].as_str().unwrap_or("").trim();
                let saved_base = saved["source"]["url"].as_str().unwrap_or("").trim();
                if form_token.is_empty() && form_base == saved_base {
                    crate::plans::relay_status(&saved)
                } else {
                    // 表单里有新令牌或新地址：按表单那份直接打一次（不落盘）
                    let fw_id = item["source"]["checkin"]["framework"].as_str()
                        .or_else(|| item["source"]["framework"].as_str())
                        .or_else(|| saved["source"]["framework"].as_str())
                        .unwrap_or("");
                    match crate::relay::framework(fw_id) {
                        Some(fw) => {
                            let base = if form_base.is_empty() { saved_base } else { form_base };
                            let token = if form_token.is_empty() {
                                // 表单没填就用台账里存的
                                saved["source"]["token_ref"].as_str()
                                    .and_then(|k| crate::secrets::get(k))
                                    .unwrap_or_default()
                            } else { form_token };
                            let uid = item["source"]["checkin"]["user_id"].as_str().unwrap_or("");
                            crate::relay::status(fw, base, &token, uid, "")
                        }
                        None => err("先选一个框架（Sub2API / New API）"),
                    }
                }
            } else {
                // 还没存的新条目：直接按表单里的框架/地址/token 试一次
                let fw_id = item["source"]["checkin"]["framework"].as_str()
                    .or_else(|| item["source"]["framework"].as_str())
                    .unwrap_or("");
                match crate::relay::framework(fw_id) {
                    Some(fw) => {
                        let base = item["source"]["url"].as_str().or_else(|| item["source"]["base"].as_str()).unwrap_or("");
                        let token = item["token"].as_str().unwrap_or("");
                        let uid = item["source"]["checkin"]["user_id"].as_str().unwrap_or("");
                        crate::relay::status(fw, base, token, uid, "")
                    }
                    None => err("先选一个框架（Sub2API / New API）"),
                }
            }
        }
        // 中转站：立刻签一次（写操作，领完回读）
        "relay_claim" => {
            let id = payload["id"].as_str().unwrap_or("");
            match crate::plans::get(id) {
                Some(p) => {
                    if p["source"]["kind"].as_str() != Some("relay") {
                        return Some(err("这份不是中转站套餐"));
                    }
                    crate::plans::relay_claim(&p)
                }
                None => err("没找到这位套餐"),
            }
        }
        // 共享会话罐：开登录窗 / 停回空白。登录窗要等人操作，不压全局锁。
        "plans_login_open" => {
            let id = payload["id"].as_str().unwrap_or("");
            match crate::plans::get(id) {
                Some(p) => {
                    let target = crate::plans::login_url(&p);
                    match crate::plans_session::handle().and_then(|h| crate::plans_session::open_login(h, &target)) {
                        Ok(m) => ok(m),
                        Err(e) => err(e),
                    }
                }
                None => err("没找到这位套餐"),
            }
        }
        "plans_jar_park" => match crate::plans_session::handle().and_then(crate::plans_session::park) {
            Ok(()) => ok("共享会话窗已停回空白"),
            Err(e) => err(e),
        },
        // 中转站登录：把共享会话窗导航到该站的签到/仪表页，登完点「取令牌」
        "relay_login_open" => {
            let id = payload["id"].as_str().unwrap_or("");
            match crate::plans::get(id) {
                Some(p) => {
                    let target = crate::plans::relay_login_url(&p);
                    if target.is_empty() {
                        return Some(err("先填站点地址"));
                    }
                    match crate::plans_session::handle().and_then(|h| crate::plans_session::open_login(h, &target)) {
                        Ok(m) => ok(m),
                        Err(e) => err(e),
                    }
                }
                None => err("没找到这位套餐"),
            }
        }
        // 中转站取令牌：在会话窗的 localStorage 里读 auth_token 存进保管箱。
        // token 不放 cookie，所以这是唯一能「登一次就自动接上」的路。
        "relay_capture_token" => crate::plans::capture_relay_token(payload["id"].as_str().unwrap_or("")),
        // ===== Web 远程控制（手机扫码）=====
        // 这些动作只给桌面端用；手机端能碰的只有 remote.rs 里 WEB_ACTIONS 那张表
        "remote_view" => {
            let mut view = crate::remote::view();
            let tunnel = crate::remote_tunnel::view();
            if let (Some(url), Some(code)) = (tunnel["url"].as_str(), view["pair"]["code"].as_str()) {
                let pair_url = format!("{url}/#t={code}");
                let qr = crate::remote::qr_svg(&pair_url);
                view["public_pair"] = json!({"url": pair_url, "qr_svg": qr});
            }
            view["tunnel"] = tunnel;
            json!({ "ok": true, "view": view })
        }
        "remote_enable" => {
            let (ok, msg) = crate::remote::start();
            if ok {
                let pair = crate::remote::new_pair();
                if let Some(e) = pair["error"].as_str() { let _ = crate::remote::stop(); err(e) }
                else { json!({ "ok": true, "msg": msg, "pair": pair }) }
            } else {
                err(&msg)
            }
        }
        "remote_disable" => {
            let (done, msg) = crate::remote::stop();
            if done { ok(&msg) } else { err(&msg) }
        }
        "remote_code" => {
            let pair = crate::remote::new_pair();
            if let Some(e) = pair["error"].as_str() { err(e) } else { json!({ "ok": true, "pair": pair }) }
        }
        "remote_tunnel_start" => {
            let email = payload["email"].as_str().unwrap_or("");
            match crate::remote::start_tunnel(email) {
                Ok(()) => ok("正在建立公网连接"),
                Err(e) => err(&e),
            }
        }
        "remote_tunnel_stop" => match crate::remote::stop_tunnel() {
            Ok(()) => ok("公网连接已关闭"),
            Err(e) => err(&e),
        },
        "remote_device_revoke" => {
            let id = payload["id"].as_str().unwrap_or("").to_string();
            if crate::remote::revoke(&id) {
                ok("已吊销，那台设备下次请求会被拒")
            } else {
                err("没有这个已配对设备")
            }
        }

        // ===== 数据根与空间治理 =====
        // sizes=false 只报位置和各盘余量（毫秒级）；sizes=true 交给后台线程数，先回 counting
        "storage_report" => {
            if payload["sizes"].as_bool().unwrap_or(false) {
                crate::storage::sizes_report(payload["refresh"].as_bool().unwrap_or(false))
            } else {
                json!({ "ok": true, "report": crate::storage::report(false), "junk": [] })
            }
        }

        "storage_migrate" => {
            let target = payload["target"].as_str().unwrap_or("").trim().to_string();
            if payload["confirm"].as_bool() != Some(true) {
                return Some(err(
                    "搬家会改写各账号档案里存的绝对路径、并把换号入口重新挂一遍，确认后才执行",
                ));
            }
            crate::storage::migrate(&target)
        }

        "storage_rollback" => crate::storage::rollback(),

        // 把已有账号各自揣着的可再生大文件收进共享层（不填 app 就所有支持的产品都过一遍）
        "storage_dedup" => {
            let one = payload["app"].as_str().unwrap_or("").trim().to_string();
            let notes = if one.is_empty() {
                space::dedup_all()
            } else {
                space::dedup_app(&one)
            };
            if notes.is_empty() {
                ok("没有可共用的大目录，磁盘占用没变")
            } else {
                ok(notes.join("\n"))
            }
        }

        "junk_clean" => {
            let ids: Vec<String> = payload["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                return Some(err("没说要清理哪几项"));
            }
            let (o, m) = crate::storage::junk_clean(&ids);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        // ===== 凭据保护（DPAPI + 可选主密码）=====
        "vault_state" => secrets::status_json(),

        "vault_set_password" => {
            let p1 = payload["pwd"].as_str().unwrap_or("");
            let p2 = payload["again"].as_str().unwrap_or("");
            let hint = payload["hint"].as_str().unwrap_or("");
            let (o, m) = secrets::set_password(p1, p2, hint);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "vault_unlock" => {
            let (o, m) = secrets::unlock(payload["pwd"].as_str().unwrap_or(""));
            if o {
                let n = sweep_plaintext();
                ok(format!(
                    "{}{}",
                    m,
                    if n > 0 {
                        format!("顺手把 {} 处残留明文也收进了保管箱。", n)
                    } else {
                        String::new()
                    }
                ))
            } else {
                err(m)
            }
        }

        "vault_lock" => ok(secrets::lock()),

        "vault_clear_password" => {
            if payload["confirm"].as_bool() != Some(true) {
                return Some(err("移除主密码后，凭据只剩 Windows 账户这一层保护，确认后才做"));
            }
            let (o, m) = secrets::remove_password();
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        // 设置 → AI 识别：拉当前 base_url + key 支持哪些模型，填进「模型名」
        "ai_list_models" => {
            let base = payload["base"].as_str().unwrap_or("").trim().to_string();
            let key = payload["key"].as_str().unwrap_or("").trim().to_string();
            let base = if base.is_empty() {
                crate::ai::DEFAULT_BASE.to_string()
            } else {
                base
            };
            let (good, msg, ids) = keys::probe_models(&base, &key);
            json!({ "ok": good, "msg": msg, "models": ids })
        }

        // ===== 每日签到 =====
        // view 用缓存（界面 4 秒一轮不能每次都打六家接口），refresh 才真去查
        "checkin_view" => crate::checkin::view(),
        // 点「刷新状态」不再同步等一整轮：立刻回快照 + 后台去问（见 checkin::refresh_async）。
        // 同步那版一轮 4~51 秒，全程压着全局锁，点完之后所有动作排队——
        // 2026-11-05 她说的"每次等好几分钟才响应"就是这条。
        "checkin_refresh" => crate::checkin::refresh_async(),
        // 只重查一家（或一个账号）：她把这一行的 ↻ 点一下，不要为了一行去问六家
        "checkin_refresh_one" => {
            let store = payload["store"].as_str().unwrap_or("");
            let acct = payload["account"].as_str().unwrap_or("");
            let app = payload["app"].as_str().unwrap_or("");
            let pair = if acct.is_empty() || app.is_empty() {
                None
            } else {
                Some((app, acct))
            };
            crate::checkin::refresh_one(store, pair)
        }

        // 登录并领取：拉起客户端 + 登记一条待办，之后由后台每 5 秒回来看一眼、
        // 一能领就替她领掉。这里**不等**——等她登录是几十秒到几分钟的事，
        // 同步等会把整条命令锁占住，界面上别的按钮全得排队。
        "checkin_login_claim" => {
            let store = payload["store"].as_str().unwrap_or("");
            let acct = payload["account"].as_str().unwrap_or("");
            // 这一组动作不挂某个"当前选中产品"（app_free 里没有 app_id），
            // 所以 app id 必须由界面显式带上：store 名与 app id 不是一回事
            // （Trae 两边分别叫 trae-cn / traework-cn）。
            let id = payload["app"].as_str().unwrap_or("");
            let app = match reg::app_def(id) {
                Some(a) => a,
                None => return Some(err("未知 Agent，没法拉起客户端")),
            };
            let exe = match reg::resolve_exe(&app) {
                Some(e) => e,
                None => {
                    return Some(err(format!(
                        "没找到 {} 的可执行文件（{}），先装它再登录",
                        app.name,
                        app.exes.first().cloned().unwrap_or_default()
                    )))
                }
            };
            // 已经在跑就不重复起（重复起会把已有窗口抢到前台，看着像"点了好几次才开"）
            let snap = crate::procs::snapshot_fresh();
            let live = crate::procs::program_pids_app(&app, &snap);
            let launched = if live.is_empty() {
                let r = crate::procs::launch_default_app(&app, &exe).map(|_| ());
                match r {
                    Ok(_) => true,
                    Err(e) => return Some(err(format!("启动 {} 失败：{}", app.name, e))),
                }
            } else {
                false
            };
            let mut v = crate::checkin::want_claim(id, store, acct);
            if let Some(o) = v.as_object_mut() {
                o.insert("launched".into(), json!(launched));
            }
            v
        }

        "checkin_claim" => {
            // account 给了就是"领这个号那一份"：签到页按账号展开之后，两个号各有各的
            // 当日名额，不能都落到"当前登着的那个号"头上
            let store = payload["store"].as_str().unwrap_or("");
            let acct = payload["account"].as_str().unwrap_or("");
            let app = crate::local_quota::app_for_store(store).unwrap_or("");
            let pair = if acct.is_empty() || app.is_empty() {
                None
            } else {
                Some((app, acct))
            };
            crate::checkin::claim(store, pair)
        }
        // 补记外部签到：她在官方客户端里自己签的，日志里标注"非驾驶舱领取"，
        // 并把当天记成完成，防止自动领再发一次
        "checkin_external" => {
            let store = payload["store"].as_str().unwrap_or("");
            let acct = payload["account"].as_str().unwrap_or("");
            crate::checkin::record_external(store, acct)
        }
        // 导出领取日志：后端把 CSV 写进「下载」文件夹并回报完整路径。
        // 以前走 WebView2 匿名下载，文件不知道落哪儿（2026-11-08 她报的）
        "checkin_export" => crate::checkin::export_csv(payload["csv"].as_str().unwrap_or("")),
        // 打开一个文件夹（导出完成后「打开所在文件夹」用）。只开目录，不开文件
        "reveal_dir" => {
            let d = payload["dir"].as_str().unwrap_or("");
            if d.is_empty() || !std::path::Path::new(d).is_dir() {
                return Some(err("文件夹不存在，可能被挪走了"));
            }
            let mut command = std::process::Command::new("explorer");
            command.arg(d);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            match command.spawn() {
                Ok(_) => ok("已打开所在文件夹"),
                Err(e) => err(format!("打开失败：{}", e)),
            }
        }
        "checkin_auto" => {
            // 只提交改到的那几个键。整份 settings 当补丁传回去，会顺带把
            // ai.key 那种"界面上是空的、真值在保管箱里"的字段当成用户清空了
            let mut patch = serde_json::Map::new();
            if let Some(v) = payload["enabled"].as_bool() {
                patch.insert("enabled".into(), json!(v));
            }
            if let Some(v) = payload["auto"].as_object() {
                patch.insert("auto".into(), json!(v.clone()));
            }
            if let Some(value) = payload.get("window_minutes") {
                if crate::settings::checkin_window(&payload).is_none() {
                    return Some(err("自动领取时间范围无效"));
                }
                patch.insert("window_minutes".into(), value.clone());
            } else if payload.get("window_start").is_some() || payload.get("window_end").is_some() {
                let current = crate::settings::get();
                let legacy = json!({
                    "window_start": payload.get("window_start").unwrap_or(&current["checkin"]["window_start"]),
                    "window_end": payload.get("window_end").unwrap_or(&current["checkin"]["window_end"]),
                });
                let Some(window) = crate::settings::checkin_window(&legacy) else {
                    return Some(err("自动领取时间范围无效"));
                };
                for key in ["window_start", "window_end"] { patch.insert(key.into(), legacy[key].clone()); }
                patch.insert("window_minutes".into(), json!(window));
            }
            if let Some(v) = payload["remind"].as_bool() {
                patch.insert("remind".into(), json!(v));
            }
            if let Some(v) = payload["remind_at"].as_str() {
                patch.insert("remind_at".into(), json!(v));
            }
            if let Some(v) = payload["remind_mute"].as_object() {
                patch.insert("remind_mute".into(), json!(v.clone()));
            }
            crate::settings::update(&json!({ "checkin": patch }));
            ok("已保存")
        }

        "kill_pids" => {
            let pids: Vec<u32> = payload["pids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_u64().map(|x| x as u32))
                        .collect()
                })
                .unwrap_or_default();
            procs::kill_pids(&pids);
            ok(format!("已结束 {} 个进程", pids.len()))
        }

        "delete_backup" => {
            let (o, m) = space::delete_backup(payload["file"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "open_project_link" => {
            let path = payload["path"].as_str().unwrap_or("");
            if !["", "/releases", "/releases/latest", "/issues", "/issues/new",
                "/blob/HEAD/LICENSE", "/blob/HEAD/docs/USER_MANUAL.md",
                // 法律与反代文档：界面上的「完整条款 / 风险与配置」直接指到这里
                "/blob/HEAD/docs/LEGAL.md", "/blob/HEAD/docs/PROXY.md"].contains(&path) {
                return Some(err("不支持的项目链接"));
            }
            let mut command = std::process::Command::new("explorer.exe");
            command.arg(format!("https://github.com/shen1950/agent-cockpit{}", path));
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            match command.spawn() {
                Ok(_) => ok("已在系统浏览器打开"),
                Err(e) => err(format!("打开链接失败：{}", e)),
            }
        }

        "open_data_dir" => {
            let (o, m) = space::open_dir(&reg::base_dir().to_string_lossy());
            if o { ok(m) } else { err(m) }
        }

        "proxy_start" => {
            st.proxy.set_config(
                payload["upstream"].as_str(),
                payload["strategy"].as_str(),
            );
            let (upstream, strategy) = st.proxy.config();
            // 只覆盖 upstream / strategy，pools 与 dist 必须原地保留（否则一开反代上游组就没了）
            let mut cfg = reg::load_config();
            if !cfg["proxy"].is_object() {
                cfg["proxy"] = json!({});
            }
            cfg["proxy"]["upstream"] = json!(upstream);
            cfg["proxy"]["strategy"] = json!(strategy);
            reg::save_config(&cfg);
            let port = crate::settings::get()["proxy"]["port"]
                .as_u64()
                .unwrap_or(8788) as u16;
            let (o, m) = st.proxy.start(port);
            if o {
                ok(m)
            } else {
                err(m)
            }
        }

        "proxy_stop" => {
            let (o, m) = st.proxy.stop();
            if o {
                // 反代一停，客户端里指向本机网关的模型条目就没有上游了。
                // 清理要起内置 Python 读 SQLite，不能压在这条命令上同步等：
                // 第一次跑还要解压运行环境，界面会像卡死。丢给后台，结果记日志。
                let port = st.proxy.port();
                std::thread::spawn(move || {
                    let cleaned = crate::gateway_cleanup::sweep(port, None);
                    let removed = cleaned["removed"].as_u64().unwrap_or(0);
                    let notes: Vec<String> = cleaned["notes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                    crate::lifecycle::note(&format!(
                        "反代已停止：清理 {removed} 条网关模型{}",
                        if notes.is_empty() {
                            String::new()
                        } else {
                            format!("；{}", notes.join("；"))
                        }
                    ));
                });
                ok(format!("{m}，正在清理客户端里的网关模型"))
            } else {
                err(m)
            }
        }

        // ── 反代：上游组（成员的归属） ──
        "proxy_pool_upsert" => {
            let (o, m) = crate::gateway::upsert_pool(&payload["item"]);
            if o { ok(m) } else { err(m) }
        }

        "proxy_pool_delete" => {
            let (o, m) = crate::gateway::remove_pool(payload["id"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        // ── 反代：对外分发的 API Key ──
        "proxy_dist_create" => {
            let (o, m) = crate::gateway::upsert_dist(&payload["item"]);
            if o { ok(m) } else { err(m) }
        }

        "proxy_dist_update" => {
            let (o, m) = crate::gateway::upsert_dist(&payload["item"]);
            if o { ok(m) } else { err(m) }
        }

        "proxy_dist_delete" => {
            let (o, m) = crate::gateway::remove_dist(payload["id"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "proxy_dist_toggle" => {
            let (o, m) = crate::gateway::toggle_dist(payload["id"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        // ── 反代：来源级开关（停用后所有上游组与模型目录立即排除它） ──
        "proxy_source_toggle" => {
            let (o, m) = crate::gateway::toggle_source(payload["src"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "proxy_provider_toggle" => {
            let id = payload["id"].as_str().unwrap_or("");
            // app_free 返回 Option：这里不能用 `?`（那是给 Result 用的），
            // 找不到就把原因原样回给界面，而不是悄悄落成"未选择 Agent"
            let row = match crate::gateway::provider_by_id(id) {
                Some(r) => r,
                None => return Some(err("没找到这个供应商")),
            };
            let (o, m) = crate::gateway::toggle_source(row["src"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "proxy_provider_upsert" => {
            let (o, m) = crate::gateway::upsert_provider(&payload["item"]);
            if o { ok(m) } else { err(m) }
        }

        "proxy_provider_delete" => {
            let (o, m) = crate::gateway::remove_provider(payload["id"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "proxy_provider_set_enabled" => {
            let enabled = match payload["enabled"].as_bool() {
                Some(value) => value,
                None => return Some(err("请指定供应商启用状态")),
            };
            let (o, m) = crate::gateway::set_provider_enabled(payload["id"].as_str().unwrap_or(""), enabled);
            if o { ok(m) } else { err(m) }
        }

        "proxy_provider_save" => {
            let row = match crate::gateway::ensure_provider_pool(payload["id"].as_str().unwrap_or("")) {
                Ok(r) => r,
                Err(e) => return Some(err(e)),
            };
            ok(format!("已保存「{}」", row["name"].as_str().unwrap_or("供应商")))
        }

        // 点了「显示」才把明文取出来；列表里永远是打码的
        "proxy_dist_reveal" => {
            match crate::gateway::reveal_dist(payload["id"].as_str().unwrap_or("")) {
                Some(k) => ok(k),
                None => err("没找到这条分发记录"),
            }
        }

        // 可勾选的成员清单：按 Agent 分组列账号 + API 台账里的 Key
        "proxy_members" => ok(json!({ "members": crate::gateway::member_options() }).to_string()),

        "proxy_providers" => ok(json!({ "providers": crate::gateway::provider_options() }).to_string()),

        // 「可用模型」面板：把所有上游组当前真能调的模型按厂商分组列出
        "proxy_models_list" => ok(crate::proxy::models_payload().to_string()),

        // ── OpenCode 本地桥（见 opencode.rs）──
        "opencode_models" => {
            let r = crate::opencode::models();
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": if r["ok"].as_bool().unwrap_or(false) {
                    format!("读到 {} 个模型", r["count"].as_u64().unwrap_or(0))
                } else {
                    r["error"].as_str().unwrap_or("桥没起来").to_string()
                },
                "result": r,
            })
        }
        "opencode_test" => {
            let model = payload["model"].as_str().unwrap_or("");
            let r = crate::opencode::test(model);
            let out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["error"].as_str()
                    .or_else(|| r["content"].as_str())
                    .unwrap_or("测完了"),
                "result": r,
            });
            record_probe(&out, "opencode", model);
            out
        }

        // ── Qoder / Qoder CN 模型反代（见 qproxy.rs） ──
        "qproxy_status" => ok(crate::qproxy::view().to_string()),

        // 探一个账号：默认连推理一起试（花几个 token），infer=false 只验令牌；deep=false 走快档
        "qproxy_probe" => {
            let owner = payload["app"].as_str().unwrap_or("");
            let model = payload["model"].as_str().unwrap_or("auto");
            let r = crate::qproxy::probe(
                payload["app"].as_str().unwrap_or(""),
                payload["name"].as_str().unwrap_or(""),
                payload["infer"].as_bool().unwrap_or(true),
                payload["deep"].as_bool().unwrap_or(true),
                payload["model"].as_str().unwrap_or("auto"),
            );
            let out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["text"].as_str().unwrap_or("探完了"),
                "result": r,
            });
            record_probe(&out, owner, model);
            out
        }

        // 一键：探测 → 建/复用池 → 生成/复用接入密钥 → 起反代
        "qproxy_oneclick" => {
            let r = crate::qproxy::one_click(
                &st.proxy,
                payload["infer"].as_bool().unwrap_or(true),
            );
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("跑完了"),
                "result": r,
            })
        }

        // 接入密钥 的明文：界面点「显示」才取
        "qproxy_reveal" => {
            let k = crate::qproxy::dist_reveal();
            if k.is_empty() {
                err("还没有 Qoder 的接入密钥：到「接入密钥」表里生成一把，勾上要用它的上游组")
            } else {
                ok(k)
            }
        }

        // Qoder CN：让官方 CLI 登录这个账号（设备码，点一次浏览器就完事）
        "qproxy_cn_login" => {
            let r = crate::qproxy::cn_login(payload["name"].as_str().unwrap_or(""));
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or(""),
                "result": r,
            })
        }

        // Qoder CN 本地桥：开 / 关 / 看状态
        "qproxy_cn_bridge" => {
            let name = payload["name"].as_str().unwrap_or("");
            if payload["on"].as_bool().unwrap_or(false) {
                let (o, m) = crate::qproxy::cn_bridge_start(name);
                json!({ "ok": o, "msg": m })
            } else {
                let (o, m) = crate::qproxy::cn_bridge_stop();
                json!({ "ok": o, "msg": m })
            }
        }

        // ── WorkBuddy 国内版 / WorkBuddy AI（见 wbproxy.rs）──
        "wproxy_status" => ok(crate::wbproxy::view().to_string()),

        // 首次：从本机 agenthub 读一次解密密钥，存进保管箱（DPAPI）
        "wproxy_import_secret" => match crate::wbproxy::import_secret_from_agenthub() {
            Ok(m) => ok(m),
            Err(e) => err(e),
        },

        // 手动粘贴那把 base64（读不到 agenthub 时的退路）
        "wproxy_set_secret" => match crate::wbproxy::set_secret(
            payload["value"].as_str().unwrap_or(""),
        ) {
            Ok(m) => ok(m),
            Err(e) => err(e),
        },

        // 探一个账号：只打额度接口，不花积分
        "wproxy_probe" => {
            let r = crate::wbproxy::probe(
                payload["app"].as_str().unwrap_or(""),
                payload["name"].as_str().unwrap_or(""),
            );
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("探完了"),
                "result": r,
            })
        }

        // 用指定模型发一次极小补全：验证账号、模型名和整条上游链路
        "wproxy_test" => {
            let owner = payload["app"].as_str().unwrap_or("");
            let model = payload["model"].as_str().unwrap_or("");
            let r = crate::wbproxy::test(
                payload["app"].as_str().unwrap_or(""),
                payload["name"].as_str().unwrap_or(""),
                payload["model"].as_str().unwrap_or(""),
            );
            let out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["error"].as_str()
                    .or_else(|| r["content"].as_str())
                    .unwrap_or("测完了"),
                "result": r,
            });
            record_probe(&out, owner, model);
            out
        }

        // 一键：探活 → 建/复用池 → 生成/复用接入密钥 → 起反代
        "wproxy_oneclick" => {
            let r = crate::wbproxy::one_click(
                &st.proxy,
                payload["infer"].as_bool().unwrap_or(true),
            );
            let mut out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("跑完了"),
                "result": r,
            });
            // 密钥还没导入时要说清「缺什么」，界面据此弹导入入口
            if r["need"].as_str() == Some("secret") {
                out["need"] = json!("secret");
            }
            out
        }

        "wproxy_reveal" => {
            let k = crate::wbproxy::dist_reveal();
            if k.is_empty() {
                err("还没有 WorkBuddy 的接入密钥：到「接入密钥」表里生成一把，勾上要用它的上游组")
            } else {
                ok(k)
            }
        }

        // ── Trae CN（见 traeproxy.rs）──
        // 读缓存（界面轮询用这个）
        "trae_status" => ok(crate::traeproxy::view().to_string()),

        // 显式刷新：起 agenthub 读令牌与模型目录、重算出口 IP
        "trae_refresh" => {
            crate::traeproxy::refresh();
            let v = crate::traeproxy::view();
            let models = v["models"].as_array().map(|a| a.len()).unwrap_or(0);
            ok(format!("Trae 令牌、模型目录（{} 个模型）、出口 IP 已重读", models))
        }

        // 单发探针：花几个积分，验证「翻译 + 出口 IP + 真模型」整条链
        "trae_probe" => {
            let model = payload["model"].as_str().unwrap_or("glm-5.3-flash");
            let r = crate::traeproxy::probe(
                payload["app"].as_str().unwrap_or("traework-cn"),
                payload["name"].as_str().unwrap_or(""),
                model,
            );
            let out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["error"].as_str()
                    .or_else(|| r["message"].as_str())
                    .unwrap_or("探完了"),
                "result": r,
            });
            // 统计键的 owner 固定是 trae（models_payload 里 Trae 模型一律 owned_by=trae），
            // 不是 payload 里那个 traework-cn 账号 app id。
            record_probe(&out, "trae", model);
            out
        }

        // 一键：刷新 → 探一发 → 建/复用池 → 生成/复用 Key → 起反代
        "trae_oneclick" => {
            let r = crate::traeproxy::one_click(
                &st.proxy,
                payload["model"].as_str().unwrap_or("glm-5.3-flash"),
                payload["skip_probe"].as_bool().unwrap_or(false),
            );
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("跑完了"),
                "result": r,
            })
        }

        // 运行日志（启动 / 退出 / panic）：设置 → 运行日志 和齿轮菜单都读这一条。
        // 只回尾部若干行加文件位置——这文件会一直长，不能整份灌进界面。
        "log_tail" => {
            let n = payload["lines"].as_u64().unwrap_or(120).clamp(10, 800) as usize;
            json!({
                "ok": true,
                "path": crate::lifecycle::path().display().to_string(),
                "lines": crate::lifecycle::tail(n),
            })
        }

        "trae_reveal" => {
            let k = crate::traeproxy::dist_reveal();
            if k.is_empty() {
                err("还没有 Trae 的接入密钥：到「接入密钥」表里生成一把，勾上要用它的上游组")
            } else {
                ok(k)
            }
        }

        // ── AStudio（见 asproxy.rs）──
        // 模型令牌在 astron-session.json 的 modelBearerToken，直连讯飞云端
        // model-gateway（OpenAI 兼容，不需要协议翻译）。
        "astudio_status" => ok(crate::asproxy::view().to_string()),

        // 只验令牌：不发模型请求（不花积分）
        "astudio_probe" => {
            let r = crate::asproxy::probe();
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["text"].as_str().unwrap_or("探完了"),
                "result": r,
            })
        }

        // 用指定模型发一次极小补全：验证「令牌 + 网关 + 模型名」整条链
        "astudio_test" => {
            let model = payload["model"].as_str().unwrap_or("spark-x2.6-4b");
            let r = crate::asproxy::test(model);
            let out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["error"].as_str().unwrap_or("测完了"),
                "result": r,
            });
            record_probe(&out, "astudio", model);
            out
        }

        // 清令牌缓存 + 拉一次账号级实时模型清单（Cookie 打 /bot/models/configs）
        "astudio_refresh" => {
            crate::asproxy::invalidate();
            let r = crate::asproxy::models_live();
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["error"].as_str().unwrap_or("模型清单已刷新"),
                "result": r,
            })
        }

        // 一键：建/复用池 → 生成/复用接入密钥 → 起反代
        "astudio_oneclick" => {
            let r = crate::asproxy::one_click(&st.proxy);
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("跑完了"),
                "result": r,
            })
        }

        "astudio_reveal" => {
            let k = crate::asproxy::dist_reveal();
            if k.is_empty() {
                err("还没有 AStudio 的接入密钥：到「接入密钥」表里生成一把，勾上要用它的上游组")
            } else {
                ok(k)
            }
        }

        "zcproxy_setup" => match crate::zcproxy::setup() {
            Ok(result) => json!({"ok":true,"msg":result["msg"],"result":result}), Err(message) => err(message),
        },
        "zcproxy_status" => json!({"ok":true,"result":crate::zcproxy::view()}),
        "zcproxy_oneclick" => match crate::zcproxy::one_click(&st.proxy, payload["name"].as_str().unwrap_or("")) {
            Ok(result) => json!({"ok":true,"msg":result["msg"],"result":result}), Err(message) => err(message),
        },
        "zcproxy_test" => {
            let model = payload["model"].as_str().unwrap_or("");
            let result = crate::zcproxy::test(payload["name"].as_str().unwrap_or(""), payload["model"].as_str().unwrap_or(""));
            let out = json!({"ok":result["ok"],"result":result});
            record_probe(&out, "zcode", model);
            out
        },

        // ── MiniMax Code（见 mmproxy.rs）──
        // 上游是 Anthropic 协议（/messages），反代这层翻成 OpenAI 形状给客户端用。
        "minimax_status" => ok(crate::mmproxy::view().to_string()),

        // 只验令牌：不发模型请求（不花积分）
        "minimax_probe" => {
            let r = crate::mmproxy::probe();
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["text"].as_str().unwrap_or("探完了"),
                "result": r,
            })
        }

        // 用指定模型发一次极小补全（约 10 token）
        "minimax_test" => {
            let model = payload["model"].as_str().unwrap_or("MiniMax-M3.1-Flash");
            let r = crate::mmproxy::test(model);
            let out = json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["error"].as_str().unwrap_or("测完了"),
                "result": r,
            });
            record_probe(&out, "minimax", model);
            out
        }

        // 刷新 OAuth 令牌（轮换制，只有真过期才换；成功立刻写回 auth.json）
        "minimax_refresh" => {
            let r = crate::mmproxy::refresh_now();
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("刷新完了"),
                "result": r,
            })
        }

        // 一键：建/复用上游组 → 建/复用接入密钥 → 起反代
        "minimax_oneclick" => {
            let r = crate::mmproxy::one_click(&st.proxy);
            json!({
                "ok": r["ok"].as_bool().unwrap_or(false),
                "msg": r["msg"].as_str().unwrap_or("跑完了"),
                "result": r,
            })
        }

        "minimax_reveal" => {
            let k = crate::mmproxy::dist_reveal();
            if k.is_empty() {
                err("还没有 MiniMax Code 的接入密钥：点「一键反代」会自动建一把")
            } else {
                ok(k)
            }
        }

        "qwbridge_start" => crate::qwbridge::start(),
        "qwbridge_stop" => crate::qwbridge::stop(),
        "qwbridge_probe" => json!({ "ok": true, "result": crate::qwbridge::probe() }),
        "qwbridge_model_ids" => crate::qwbridge::model_ids(),
        // 一键：验登录态 → 起桥 → 接线（缺才建）→ 起反代，一个按钮走完
        "qwbridge_oneclick" => crate::qwbridge::one_click(&st.proxy),
        "qwbridge_reveal" => {
            let k = crate::qwbridge::reveal();
            if k.is_empty() {
                err("还没有千问办公的接入密钥：到「接入密钥」表里生成一把，勾上「千问办公 上游组」")
            } else {
                ok(k)
            }
        }
        "qwbridge_test" => {
            let model = payload["model"].as_str().unwrap_or("flash");
            let out = json!({ "ok": true, "result": crate::qwbridge::test(model) });
            // 外层 ok 恒 true，真正的成败在 result.ok（见 probe_ok）
            record_probe(&out, "qwenwork", model);
            out
        }

        // ── 妙手（进程内云端直连，见 pawbridge.rs；旧命名管道桥已废弃）──
        "pawbridge_probe" => json!({ "ok": true, "result": crate::pawbridge::probe() }),
        "pawbridge_model_ids" => crate::pawbridge::model_ids(),
        // 一键：验令牌 → 接线（缺才建）→ 起反代。不再拉起妙手、不再起桥。
        "pawbridge_oneclick" => crate::pawbridge::one_click(&st.proxy),
        "pawbridge_reveal" => {
            let k = crate::pawbridge::reveal();
            if k.is_empty() {
                err("还没有妙手的接入密钥：到「接入密钥」表里生成一把，勾上「妙手 上游组」")
            } else {
                ok(k)
            }
        }
        "pawbridge_test" => {
            let model = payload["model"].as_str().unwrap_or("LongCat-2.0");
            let out = json!({ "ok": true, "result": crate::pawbridge::test(model) });
            // 外层 ok 恒 true，真正的成败在 result.ok（见 probe_ok）
            record_probe(&out, "catpaw", model);
            out
        }

        // 豆包：清单是本地固定的两个模式（默认/深度思考），不联网
        "doubao_model_ids" => {
            let models = crate::doubao::models();
            json!({"ok": true, "count": models.len(), "models": models})
        },
        "doubao_test" => {
            let model = payload["model"].as_str().unwrap_or("doubao");
            let out = json!({ "ok": true, "result": crate::doubao::test(model) });
            // 外层 ok 恒 true，真正的成败在 result.ok（同 pawbridge_test）
            record_probe(&out, "doubao", model);
            out
        }

        "key_upsert" => {
            let started = std::time::Instant::now();
            let (o, m, sid) = keys::upsert_site(&payload["item"]);
            let out = if o {
                // 带上最终站点 id 与落盘后的站点对象：同名站/同地址站会被并进来，
                // 前端拿它立刻重画，不必等下一趟整页状态刷新（保存关窗慢的直接原因）
                json!({ "ok": true, "msg": m, "site": sid,
                        "site_obj": keys::site_view(&sid) })
            } else {
                err(m)
            };
            crate::lifecycle::note_slow("保存站点", started.elapsed().as_millis());
            out
        }

        "key_upsert_key" => {
            let started = std::time::Instant::now();
            let site = payload["site"].as_str().unwrap_or("").to_string();
            let (o, m, kid) = keys::upsert_key(&site, &payload["item"]);
            let out = if o {
                json!({ "ok": true, "msg": m, "id": kid,
                        "site_obj": keys::site_view(&site) })
            } else {
                err(m)
            };
            crate::lifecycle::note_slow("保存密钥", started.elapsed().as_millis());
            out
        }

        "key_delete" => {
            let (o, m) = keys::remove_site(payload["site"].as_str().unwrap_or(""));
            if o { ok(m) } else { err(m) }
        }

        "key_delete_key" => {
            let (o, m) = keys::remove_key(
                payload["site"].as_str().unwrap_or(""),
                payload["id"].as_str().unwrap_or(""),
            );
            if o { ok(m) } else { err(m) }
        }

        // 查重：同一个 key 原文在台账里出现 ≥2 条的组，交给界面勾选后走 key_delete_batch
        "key_dedup_scan" => {
            let (locked, groups) = keys::dedup_scan();
            json!({ "ok": true, "locked": locked, "groups": groups })
        }

        // 密钥搜索：拿一段 key 去全台账里定位（原文全等 / 打码串全等 / 片段包含三档）
        "key_search" => {
            let q = payload["query"].as_str().unwrap_or("");
            keys::search_keys(q)
        }

        // 批量改属性：ids = [{site, id}]，patch 里出现哪些字段就改哪些。
        // 站点内勾一批 → 改用途 / 改过期日 / 改模型清单 / 开关进反代，一次落盘。
        "key_batch_update" => {
            let pairs = ids_of(&payload);
            let patch = payload.get("patch").cloned().unwrap_or_else(|| json!({}));
            if pairs.is_empty() {
                return Some(err("没勾任何要改的 key"));
            }
            if patch.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                return Some(err("没说要改什么"));
            }
            let (n, misses) = keys::update_keys_batch(&pairs, &patch);
            let mut m = format!("已改 {n} 条");
            if !misses.is_empty() {
                m.push_str(&format!("，{} 条没找到（可能已被删）", misses.len()));
            }
            if n > 0 { ok(m) } else { err("一条都没改到") }
        }

        // 批量移到另一个站点：原站点删、目标站点按原 id 追加，已有同一条原文的跳过
        "key_batch_move" => {
            let pairs = ids_of(&payload);
            let target = payload["target"].as_str().unwrap_or("");
            if pairs.is_empty() {
                return Some(err("没勾任何要挪的 key"));
            }
            if target.is_empty() {
                return Some(err("没选要挪到哪个站点"));
            }
            let (moved, dupes, dupe_names, misses) = keys::move_keys_batch(&pairs, target);
            if moved == 0 && dupe_names.is_empty() && !misses.is_empty() {
                return Some(err(misses.join("；")));
            }
            let mut m = format!("已挪过去 {moved} 条");
            if dupes > 0 {
                m.push_str(&format!("；{} 条目标站里已经有了，跳过（{}）", dupes, dupe_names.join("、")));
            }
            ok(m)
        }

        // 站点排序：order = 全部站点 id 的新顺序（拖拽落盘用）
        "site_reorder" => {
            let order: Vec<String> = payload["order"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if order.is_empty() {
                return Some(err("没说要排成什么顺序"));
            }
            let (o, m) = keys::reorder_sites(&order);
            if o { ok(m) } else { err(m) }
        }

        // 站点内密钥排序：site + order = 该站点 key id 的新顺序
        "key_reorder" => {
            let site = payload["site"].as_str().unwrap_or("");
            let order: Vec<String> = payload["order"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if site.is_empty() || order.is_empty() {
                return Some(err("缺站点或没说要排成什么顺序"));
            }
            let (o, m) = keys::reorder_keys(site, &order);
            if o { ok(m) } else { err(m) }
        }

        // 批量删除：ids = [{site, id}]，一次读盘写盘
        "key_delete_batch" => {
            let pairs: Vec<(String, String)> = payload["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some((
                                x["site"].as_str()?.to_string(),
                                x["id"].as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if pairs.is_empty() {
                return Some(err("没勾任何要删的 key"));
            }
            let (n, miss) = keys::remove_keys_batch(&pairs);
            if n == 0 {
                err("一条都没删掉：勾选的 key 已经不在了（列表可能过期，刷新一下再试）")
            } else {
                let extra = if miss.is_empty() {
                    String::new()
                } else {
                    format!("；另有 {} 条勾选时已不存在", miss.len())
                };
                ok(format!("已删除 {} 条 key{}", n, extra))
            }
        }

        "key_probe_models" => {
            // 「添加账号」的 API 方式里点「从上游获取」：还没进台账，直接用表单里的 base+key 探
            let base = payload["base"].as_str().unwrap_or("");
            let key = payload["key"].as_str().unwrap_or("");
            let (good, msg, ids) = keys::probe_models(base, key);
            json!({ "ok": good, "msg": msg, "models": ids })
        }

        "key_test" => {
            let site = payload["site"].as_str().unwrap_or("");
            let id = payload["id"].as_str().unwrap_or("");
            // ① 锁内快照：把 base 与 key 拿出来就撤，探测不持锁
            let (base, key) = {
                let _g = cmd_guard();
                match find_pair(site, id) {
                    Some((sobj, item)) => (
                        keys::base_for(&sobj, &item),
                        item["key"].as_str().unwrap_or("").to_string(),
                    ),
                    None => return Some(err("记录不存在")),
                }
            };
            if base.is_empty() {
                return Some(err("这个站点还没有接入点——点「改站点」把 Base URL 填上（一个站可以有 OpenAI / Anthropic / DashScope 好几种口）"));
            }
            // ② 锁外探测：站点不通时要等满超时，这几秒绝不许挡住别人加载、建卡、保存
            let (good, msg, n) = keys::probe(&base, &key);
            // ③ 锁内重读落账：这几十秒里记录可能被改过甚至删掉，只往最新那份上贴结果，
            //    不整份覆盖——否则会把别人这期间的编辑冲掉
            {
                let _g = cmd_guard();
                if let Some((_, mut item)) = find_pair(site, id) {
                    item["last_status"] = json!(if good { "ok" } else { "fail" });
                    item["last_msg"] = json!(msg.clone());
                    item["models"] = json!(n);
                    item["last_check"] = json!(chrono::Local::now().format("%m-%d %H:%M").to_string());
                    keys::upsert_key(site, &item);
                }
            }
            if good { ok(msg) } else { err(msg) }
        }

        "key_chat" => {
            // 「请求」：真发一条最小对话。测试只证明模型清单打得通，有的站点这个接口
            // 根本不验 key（小红书 Dots 实测假 key 也返回 200），真调用才见分晓。
            let site = payload["site"].as_str().unwrap_or("");
            let id = payload["id"].as_str().unwrap_or("");
            // ① 锁内快照：base / fmt / key / 模型名一次拿齐就撤，20 秒的等待不压全局锁
            let (base, fmt, key, model) = {
                let _g = cmd_guard();
                match find_pair(site, id) {
                    Some((sobj, item)) => {
                        // 地址和格式必须同源取：登记成 openai-resp 的站要打 /responses，
                        // 不能一律当 chat/completions（星驰API 已停用 chat，2026-11-20）
                        let (base, fmt) = keys::base_and_fmt(&sobj, &item);
                        (
                            base,
                            fmt,
                            item["key"].as_str().unwrap_or("").to_string(),
                            keys::models_for(&sobj, &item)
                                .into_iter()
                                .next()
                                .unwrap_or_default(),
                        )
                    }
                    None => return Some(err("记录不存在")),
                }
            };
            if base.is_empty() {
                return Some(err("这个站点还没有接入点——点「改站点」把 Base URL 填上"));
            }
            // 模型名优先用站点清单里的第一个：空着随便猜一个名字，上游多半回 400，
            // 那不叫「key 不能用」，叫「我们没告诉它调哪个模型」
            let model = if model.is_empty() {
                "gpt-4o-mini".to_string()
            } else {
                model
            };
            let (good, msg) = keys::chat_probe(&base, &key, &model, &fmt);
            if good { ok(msg) } else { err(msg) }
        }

        "key_models" => {
            // 拉取该接入点实际可调用的模型清单，供用户登记/校对
            let (sobj, item) = match find_pair(payload["site"].as_str().unwrap_or(""), payload["id"].as_str().unwrap_or("")) {
                Some(p) => p,
                None => return Some(err("记录不存在")),
            };
            let base = keys::base_for(&sobj, &item).trim_end_matches('/').to_string();
            if base.is_empty() {
                return Some(err("这个站点还没有接入点——先点「改站点」填 Base URL"));
            }
            let url = if base.ends_with("/models") {
                base.clone()
            } else if base.ends_with("/v1") {
                format!("{}/models", base)
            } else {
                format!("{}/v1/models", base)
            };
            let mut req = ureq::get(&url).timeout(std::time::Duration::from_secs(20));
            let key = item["key"].as_str().unwrap_or("").trim().to_string();
            if !key.is_empty() {
                req = req.set("Authorization", &format!("Bearer {}", key));
            }
            let body: Value = match req.call() {
                Ok(r) => match r.into_json() {
                    Ok(v) => v,
                    Err(e) => return Some(err(format!("响应不是合法 JSON：{}", e))),
                },
                Err(ureq::Error::Status(c, _)) => return Some(err(format!("HTTP {}", c))),
                Err(e) => return Some(err(keys::friendly_net_err(&e, 20))),
            };
            // OpenAI 风格 data[].id / Anthropic 风格 data[].id，都兼容
            let models: Vec<String> = body["data"]
                .as_array()
                .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect())
                .or_else(|| body["models"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect()))
                .unwrap_or_default();
            if models.is_empty() {
                return Some(err("未解析到模型清单"));
            }
            ok(json!({ "models": models }).to_string())
        }

        // 站点级拉模型：一个站的清单是共用的，不必每条 key 各拉一遍
        "site_models" => {
            let site_id = payload["site"].as_str().unwrap_or("");
            let base = payload["base"].as_str().unwrap_or("").trim().to_string();
            let sobj = match keys::sites().into_iter().find(|p| p["id"].as_str() == Some(site_id)) {
                Some(p) => p,
                None => return Some(err("站点不存在")),
            };
            if base.is_empty() {
                return Some(err("没给接入点"));
            }
            // 探活用站点下第一条有原文的 key（同一站的 key 通用），绝不让明文绕到界面
            let probe_key = match payload["key"].as_str().filter(|s| !s.trim().is_empty()) {
                Some(s) => s.trim().to_string(),
                None => sobj["keys"]
                    .as_array()
                    .and_then(|ks| ks.iter().find_map(|k| k["key"].as_str()))
                    .unwrap_or("")
                    .to_string(),
            };
            let (good, msg, ids) = keys::probe_models(&base, &probe_key);
            if !good {
                return Some(err(msg));
            }
            let mut merged: Vec<String> = sobj["models_list"]
                .as_str()
                .unwrap_or("")
                .split([',', '，', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            let mut added = 0;
            for id in &ids {
                if !merged.iter().any(|x| x == id) {
                    merged.push(id.clone());
                    added += 1;
                }
            }
            let mut upd = sobj.clone();
            upd["models_list"] = json!(merged.join(", "));
            let _ = keys::upsert_site(&upd);
            json!({
                "ok": true,
                "msg": format!("拉到 {} 个模型，站点清单里新增 {} 个", ids.len(), added),
                "models": ids,
                "models_list": merged.join(", "),
            })
        }

        "key_fetch_quota" => {
            let site = payload["site"].as_str().unwrap_or("");
            let item = match find_key(site, payload["id"].as_str().unwrap_or("")) {
                Some(k) => k,
                None => return Some(err("记录不存在")),
            };
            let (left, total, e) = keys::fetch_key_quota(&item);
            if let Some(e) = e {
                return Some(err(e));
            }
            let mut updated = item.clone();
            updated["left"] = json!(left);
            if total.is_some() {
                updated["total"] = json!(total);
            }
            updated["fetched_at"] = json!(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0));
            keys::upsert_key(site, &updated);
            match (left, total) {
                (Some(l), Some(t)) => ok(format!("已更新余额：{} / 总额 {}", gfmt(l), gfmt(t))),
                (Some(l), None) => ok(format!("已更新余额：{}", gfmt(l))),
                _ => ok("已更新"),
            }
        }

        // 贴图 / 文本 → 多模态模型 → 结构化结果，给「额度截图识别」「福利活动识别」用。
        // 图片走 dataURL 传进来，Key 只在 Rust 侧拼请求头，不下发到界面。
        "ai_ask" => {
            let prompt = payload["prompt"].as_str().unwrap_or("").to_string();
            let img = payload["image"].as_str().unwrap_or("").trim().to_string();
            let content = if img.is_empty() {
                json!(prompt)
            } else {
                json!([
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": img } },
                ])
            };
            match crate::ai::ask(content) {
                Ok(text) => json!({
                    "ok": true,
                    "text": text,
                    // 模型爱加 ```json 围栏和解释话，这里先把 JSON 抠出来再给界面
                    "json": crate::ai::first_json(&text),
                    "msg": "识别完成",
                }),
                Err(e) => err(e),
            }
        }

        // 识别期间前端每秒来问一次「现在到哪一步了」，把等待讲成人话；
        // 空闲时 ok:true + 空 text（调用收尾的一瞬会撞上，前端按没进度处理）
        "ai_progress" => {
            let (stage, chars) = crate::ai::progress();
            let text = match stage {
                1 => "连接模型中…".to_string(),
                2 => "已连上，等模型开始输出…".to_string(),
                3 => format!("模型输出中，已收 {} 字", gfmt(chars as f64)),
                _ => String::new(),
            };
            json!({ "ok": true, "text": text })
        }

        // 福利活动与邀请链接共用一份 perks.json，靠 kind 区分（官方都没接口，手动记一条）
        "open_invite_link" => {
            let url = payload["url"].as_str().and_then(|s| tauri::Url::parse(s).ok());
            match url.filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host()) {
                Some(u) => match crate::antigravity::open_browser(u.as_str()) {
                    Ok(()) => ok("已在默认浏览器打开邀请链接"),
                    Err(message) => err(message),
                },
                None => err("邀请链接需要完整的 HTTP 或 HTTPS 网页地址"),
            }
        }

        "perk_save" => {
            let p = &payload["perk"];
            match reg::change_perks(|rows| reg::put_perk(rows, p)) {
                Ok(()) => ok(if p["kind"] == "invite" { "已记下邀请链接" } else { "已记下这条福利" }),
                Err(message) => err(message),
            }
        }

        "perk_delete" => {
            let id = payload["id"].as_str().unwrap_or("");
            match reg::change_perks(|rows| {
                let index = rows.iter().position(|row| row["id"] == id).ok_or("没找到这条记录")?;
                rows.remove(index);
                Ok(())
            }) {
                Ok(()) => ok("已删除"),
                Err(message) => err(message),
            }
        }

        // 拖动排序：前端把整份新次序一次交回来。次序表必须和当前可见列表一一对应
        // （all_apps 已经滤掉隐藏的），对不上就不写——免得拖出个重复/陌生 id 把位次搅乱
        "app_reorder" => {
            let want: Vec<String> = payload["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let have: Vec<String> = reg::all_apps().iter().map(|a| a.id.clone()).collect();
            if want.len() != have.len() || want.iter().any(|w| !have.iter().any(|h| h == w)) {
                return Some(err("顺序表和当前程序列表对不上（中间有新装/卸载/隐藏的？）——重新扫描后再拖"));
            }
            reg::set_app_order(&want);
            ok("顺序已保存")
        }

        "reset_caps" => {
            state::reset_caps();
            ok("已重置多开能力判定，下次点启动会重新实测")
        }

        // ===== 把台账里的 key 注入某个 Agent 的自定义模型配置 =====
        // 归属在台账这边：动作针对的是"某条 key"，不是"选中的那个 Agent"，
        // 所以必须留在 app_free 一侧，别又被「未选择 Agent」挡住
        "inject_targets" => {
            match find_key(payload["site"].as_str().unwrap_or(""), payload["id"].as_str().unwrap_or("")) {
                Some(k) => ok(
                    json!({ "targets": inject::list_for(&k), "vault_locked": !inject::vault_ready() }).to_string(),
                ),
                None => err("台账里没找到这条 key"),
            }
        }

        "inject_apply" => {
            let apps: Vec<String> = payload["apps"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if apps.is_empty() {
                return Some(err("没说要接到哪几个程序"));
            }
            let rows = inject::apply(
                payload["site"].as_str().unwrap_or(""),
                payload["id"].as_str().unwrap_or(""),
                &apps,
            );
            let done = rows.iter().filter(|r| r["ok"] == json!(true)).count();
            let msg = rows
                .iter()
                .map(|r| {
                    format!(
                        "{}：{}",
                        r["label"].as_str().or(r["app"].as_str()).unwrap_or("?"),
                        r["msg"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Some(json!({ "ok": done > 0, "msg": msg, "rows": rows }));
        }

        "inject_revert" => inject::revert(
            payload["site"].as_str().unwrap_or(""),
            payload["id"].as_str().unwrap_or(""),
            payload["app"].as_str().unwrap_or(""),
        ),

        // ===== 本机当前登录 / 官网逐资源包额度 =====
        // 这两条都不属于某个账号：前者是"这台机器现在登的是谁"，后者是"这个产品的官网数"，
        // 所以放在 app_free 这边，不该被「未选择 Agent」挡住。
        "machine_login" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            if payload["refresh"].as_bool().unwrap_or(false) {
                crate::machine::refresh_now(&aid)
            } else {
                crate::machine::current(&aid)["value"].clone()
            }
        }

        "web_login" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            // 每个号一份会话：开的是「这张卡自己的」窗口，不是全产品共用那一个
            match crate::webquota::open_login(&aid, &slot_meta_for(&aid, payload)) {
                Ok(m) => ok(m),
                Err(e) => err(e),
            }
        }

        // CLI 类产品（Codex）的账号登录：API Key / ChatGPT OAuth / 设备码。
        // 登录态落在**这个账号自己的**目录里（data_dir），所以换号＝换目录，多开各登各的。
        "codex_login" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            let nm = payload["name"].as_str().unwrap_or("").trim().to_string();
            let data_dir = match login_slot_dir(&aid, &nm) {
                Some(d) => d,
                None => return Some(err(format!("账号「{nm}」不存在"))),
            };
            let _ = std::fs::create_dir_all(&data_dir);
            let mode = payload["mode"].as_str().unwrap_or("chatgpt");
            let r = match mode {
                "apikey" => crate::cliauth::login_apikey(&data_dir, payload["key"].as_str().unwrap_or(""))
                    .map(|m| ok(m)),
                "device" => crate::cliauth::login_browser(&data_dir, true)
                    .map(|_| ok("已开登录窗口：在终端里按提示完成设备码授权"))
                    .map_err(|e| e),
                _ => crate::cliauth::login_browser(&data_dir, false)
                    .map(|_| ok("已开登录窗口：在终端里按提示完成浏览器授权"))
                    .map_err(|e| e),
            };
            match r {
                Ok(v) => v,
                Err(e) => err(format!("登录失败：{e}")),
            }
        }

        "codex_logout" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            let nm = payload["name"].as_str().unwrap_or("").trim().to_string();
            let data_dir = match login_slot_dir(&aid, &nm) {
                Some(d) => d,
                None => return Some(err(format!("账号「{nm}」不存在"))),
            };
            match crate::cliauth::logout(&data_dir) {
                Ok(m) => ok(m),
                Err(e) => err(e),
            }
        }

        "codex_status" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            let nm = payload["name"].as_str().unwrap_or("").trim().to_string();
            let data_dir = match login_slot_dir(&aid, &nm) {
                Some(d) => d,
                None => return Some(err(format!("账号「{nm}」不存在"))),
            };
            json!({
                "ok": true,
                "status": crate::cliauth::status(&data_dir),
            })
        }

        // 「她在官网窗口里登录上了没有」——只翻 cookie 罐、不发请求，给前端那条轮询用。
        // 没有这一条，登录完还得再点一次读数才出明细，而她的预期是"我登录了，
        // 积分/用量/时间就该都在"。
        "web_session" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            let meta = slot_meta_for(&aid, payload);
            // 窗口已经被她关掉：不再问官网，直接告诉她"这扇窗没了"，前端轮询当场收尾
            let open = crate::webquota::login_window_open(&aid, &meta);
            json!({
                "ok": true,
                "signed_in": open && crate::webquota::has_session(&aid, &meta),
                "closed": !open,
            })
        }

        "web_fetch" => {
            let aid = payload["app"].as_str().unwrap_or("").to_string();
            let nm = payload["name"].as_str().unwrap_or("").trim().to_string();
            let data = crate::webquota::fetch(&aid, &slot_meta_for(&aid, payload));
            if data["ok"].as_bool() != Some(true) {
                return Some(data);
            }
            if nm.is_empty() {
                return Some(json!({ "ok": true, "data": data }));
            }
            let meta = match reg::find_instance(&aid, &nm) {
                Some(m) => m,
                None => return Some(err(format!("账号「{nm}」不存在"))),
            };
            let bound = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
            let uid = data["user_id"].as_str().unwrap_or("").to_string();
            let force = payload["force"].as_bool().unwrap_or(false);
            if !bound.is_empty() && bound != uid && !force {
                let found = data["account"].as_str().unwrap_or("").to_string();
                return Some(json!({
                    "ok": true, "data": data, "mismatch": true,
                    "card_account": meta["quota_account"].as_str().unwrap_or(""),
                    "msg": format!(
                        "官网读到的是「{}」，这张卡绑的是「{}」。要么把这张卡改绑到当前登录的号，\
                         要么给「{}」单独建一张卡。",
                        found,
                        meta["quota_account"].as_str().unwrap_or(bound.as_str()),
                        found
                    ),
                }));
            }
            let fresh = crate::webquota::apply(&meta, &data);
            reg::save_instance(&aid, &fresh);
            let packs = data["portions"].as_array().map(|a| a.len()).unwrap_or(0);
            let plan_exp = data["plan_expire"].as_str().unwrap_or("").to_string();
            let msg = format!(
                "官网读数已写进「{}」：剩 {} / 共 {}，逐笔 {} 包（套餐到期 {}）",
                nm,
                gfmt(data["left"].as_f64().unwrap_or(0.0)),
                gfmt(data["total"].as_f64().unwrap_or(0.0)),
                packs,
                if plan_exp.is_empty() { "未给出" } else { &plan_exp }
            );
            json!({ "ok": true, "data": data, "saved": true, "msg": msg })
        }

        // ===== Windows 外壳集成（桌面/开始菜单快捷方式，见 shelllink.rs）=====
        // 设置页不带选中 Agent，这三条必须走 app_free 分流，否则第一道门就报「未选择 Agent」
        "shell_shortcut_status" => crate::shelllink::status(),

        "shell_shortcut_create" => {
            crate::shelllink::create(payload["kind"].as_str().unwrap_or(""))
        }

        "shell_shortcut_remove" => {
            crate::shelllink::remove(payload["confirm"].as_bool().unwrap_or(false))
        }

        _ => return None,
    };
    Some(v)
}

/// 一份档案"是谁、还在不在用"——用来代替原来那串路径 + MB。
/// 用户面对 `C:\Users\Example\AppData\Roaming\com.qodercn.app.stable 1153 MB` 是选不出来的，
/// 她要的是"这是我天天在用的那份 / 这是那个早不登的旧号 / 这是空目录"。
/// 只扫顶层目录的修改时间，不做整树遍历（一家 13 万个文件会卡住界面）。
fn profile_facts(app_id: &str, dir: &Path, name: Option<&str>) -> Value {
    let mut newest: u64 = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if let Ok(md) = e.metadata() {
                let t = md
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if t > newest {
                    newest = t;
                }
            }
        }
    }
    let last_used = if newest == 0 {
        String::new()
    } else {
        chrono::DateTime::from_timestamp(newest as i64, 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    };
    let files = crate::identity::inspect(&dir.to_string_lossy());
    // 这份档案现在登的是谁：只有"程序当前默认档案指向它"时才读得到（其它目录是别人的号，
    // 客户端不会替我们留着登录态），读不到就留空，界面会说"没登录过"。
    let is_default = reg::profile_dir(app_id)
        .map(|p| {
            p.to_string_lossy().replace('\\', "/").to_lowercase()
                == dir.to_string_lossy().replace('\\', "/").to_lowercase()
        })
        .unwrap_or(false);
    let mut who = String::new();
    if is_default {
        if let Some(store) = crate::local_quota::store_for(app_id) {
            if let Ok(q) = crate::local_quota::fetch(store, Some(dir.to_string_lossy().as_ref())) {
                who = q.account;
            }
        }
    }
    let claimer = name.unwrap_or("").to_string();
    json!({
        "last_used": last_used,
        "files": files.files,
        "identity": files.state,
        "who": who,
        "is_default": is_default,
        "claimed_by": claimer,
    })
}

/// 这个目录还能不能当「我本地一直在用的那份档案」来接管。
///
/// 重解析点有两种，不能一起判死：
///   * **换号联接**（指向 `instances/<产品>/…`）：那份"原始档案"已经让位在别处，
///     入口被换了号，不该再拿它当原始档案——先「还原默认」。
///   * **迁移联接**（整个家目录搬去 D 盘，C 侧留个 junction 当入口，见 2026-11-22 的
///     搬迁）：它指的就是原始档案本身，程序也一直从这个路径打开，接管完全成立。
/// 早先一律按"是 junction 就等于被换号接管"处理，D 盘迁移之后新增这类产品的账号
/// 全被挡在门外（WorkBuddy AI就是这么报「没有可接管的目录」的）。
fn seedable_archive(p: &Path) -> bool {
    p.is_dir()
        && (!crate::registry::is_reparse_point(p) || crate::registry::is_relocation_link(p))
        && space::dir_has_data(p)
}

/// 「我本地一直在用的那份档案」——程序当前的默认档案，且里面真有东西。
fn seed_profile(app_id: &str) -> Option<PathBuf> {
    crate::registry::profile_dir(app_id).filter(|p| seedable_archive(p))
}

/// 退而求其次：已有账号里最近活跃的那个（用它来"继承上一个号的对话与记忆"）
fn seed_prev(app_id: &str) -> Option<PathBuf> {
    crate::registry::load_instances(app_id)
        .iter()
        .filter_map(|m| m["data_dir"].as_str().map(PathBuf::from))
        .find(|p| p.is_dir() && space::dir_has_data(p))
}

/// 新建账号时这份数据从哪儿来。抽出来给 new_instance 和 seed_sources 共用，
/// 保证向导上的推荐和真正建出来的东西一致。
///
/// auto 的规则：默认档案里那份"我一直在用的" > 已有账号里最近活跃的 > 空档。
/// 仅可换号的产品默认 `adopt`（搬过来，零拷贝，反正默认档案迟早要被 junction 取代）；
/// 可多开 / CLI 的产品默认 `copy`——**绝不搬**，用户还要用原来那份。
fn resolve_seed(
    app_id: &str,
    kind: &str,
    want: &str,
    from_arg: Option<PathBuf>,
) -> (String, Option<PathBuf>) {
    let profile = seed_profile(app_id);
    let prev = seed_prev(app_id);
    match want {
        "fresh" => ("fresh".into(), None),
        "adopt" => ("adopt".into(), profile),
        "copy" => ("copy".into(), from_arg.or(profile).or(prev)),
        _ => match profile {
            // CLI 产品（Codex / Claude Code）：登录态就是目录里的一个 JSON 文件。
            // 默认"复制本机档案"会把上一个号的 API Key / ChatGPT 令牌原样带进新号——
            // 新号登进去还是旧号。一律从空目录起，在里面登一次才是这个号的；
            // 要接管本机那个号可以显式选 adopt。
            Some(_) if kind == "cli" => ("fresh".into(), None),
            Some(p) if kind != "cli" && !crate::state::isolatable(app_id) => {
                ("adopt".into(), Some(p))
            }
            Some(p) => ("copy".into(), Some(p)),
            None => match prev {
                Some(p) => ("copy".into(), Some(p)),
                None => ("fresh".into(), None),
            },
        },
    }
}

/// 把还散在文档里的明文凭据一律收进保管箱：站点 Key、AI Key、账号 token。
/// 启动时跑一次；用户解锁保管箱之后再跑一次（锁定期间保存的东西会先留在原样）。
pub fn sweep_plaintext() -> usize {
    keys::sweep() + crate::settings::sweep() + reg::sweep_tokens()
}

fn dirs_doc_home() -> String {
    let h = reg::home();
    let docs = h.join("Documents");
    if docs.exists() {
        docs.to_string_lossy().into_owned()
    } else {
        h.to_string_lossy().into_owned()
    }
}

/// 像 Python %g 那样输出：整数量不带小数点
/// 没给数就写"没给"，不许塌成 0——"剩 0 积分"和"读不到额度"是两件不同的事
fn gfmt_opt(v: Option<f64>) -> String {
    match v {
        Some(x) => gfmt(x),
        None => "未给出".to_string(),
    }
}

fn gfmt(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{:.2}", v)
    }
}

/// 这条动作该用哪一份官网会话：有卡片就按卡片认（绑死的 userId，其次账号名），
/// 向导里卡还没建出来，就按第②步已经认出的那个 userId 开格子——这样建完卡第一次
/// 「刷新额度」用的还是同一份会话，不至于让人登两次。
fn slot_meta_for(app_id: &str, payload: &Value) -> Value {
    let nm = payload["name"].as_str().unwrap_or("").trim().to_string();
    if !nm.is_empty() {
        if let Some(m) = reg::find_instance(app_id, &nm) {
            return m;
        }
    }
    json!({ "quota_user_id": payload["user_id"].as_str().unwrap_or("").trim().to_string() })
}

/// 一次刷新读回来的东西全写进这一句：还剩多少、逐包几笔、最早哪一笔什么时候作废、
/// 每日消耗读没读到。她点一次就该知道"这次到底补齐了没有"，不用再去翻界面核对。
fn web_quota_msg(d: &Value) -> String {
    let portions = d["portions"].as_array().cloned().unwrap_or_default();
    let earliest = portions
        .iter()
        .filter_map(|p| p["expires_on"].as_str())
        .filter(|s| !s.is_empty() && *s != "未给出" && *s != "无限期")
        .min()
        .unwrap_or("")
        .to_string();
    let mut msg = format!(
        "官网读数已刷新：剩 {} / 共 {} 积分，已用 {} · 逐包 {} 笔",
        gfmt(d["left"].as_f64().unwrap_or(0.0)),
        gfmt(d["total"].as_f64().unwrap_or(0.0)),
        gfmt(d["used"].as_f64().unwrap_or(0.0)),
        portions.len()
    );
    if !earliest.is_empty() {
        msg.push_str(&format!("（最早 {} 作废）", earliest));
    }
    let pn = d["plan_name"].as_str().unwrap_or("");
    let pe = d["next_reset"].as_str().unwrap_or("");
    if !pn.is_empty() || !pe.is_empty() {
        msg.push_str(&format!(
            "\n套餐：{}{}",
            pn,
            if pe.is_empty() { String::new() } else { format!(" · {} 刷新配额", pe) }
        ));
    }
    match d["heatmap"]["items"].as_array() {
        Some(v) => msg.push_str(&format!(" · 每日消耗 {} 天", v.len())),
        None => msg.push_str(&format!(
            "\n每日消耗没读到：{}",
            d["heatmap"]["error"].as_str().unwrap_or("官网没返回")
        )),
    }
    msg
}

/// 官网会话缺失（need_login）时，降级读本机读出的 mismatch/already_bound 是换号模式的
/// 正常现象——本机登着别的号跟"这个号的官网登录态掉了"毫无关系。此时唯一正确的出口是
/// 打开这个号自己的登录窗口；上抛改绑弹窗的话，取消＝刷新不了，改绑＝双卡同号（11-25）。
fn login_gap_overrides_mismatch(v: &Value, need_login: bool) -> bool {
    need_login
        && (v["mismatch"].as_bool() == Some(true) || v["already_bound"].as_bool() == Some(true))
}

/// 改绑目标 uid 已被同程序的别的卡绑着时，返回那张卡的名字。
/// 「一个登录态只绑一个档案」原本只在首绑时查，已绑卡走 mismatch+force 就绕过去了。
fn rebind_target_taken(instances: &[Value], name: &str, uid: &str) -> Option<String> {
    if uid.is_empty() {
        return None;
    }
    instances
        .iter()
        .find(|o| {
            o["name"].as_str().unwrap_or("") != name
                && o["quota_user_id"].as_str().unwrap_or("") == uid
        })
        .map(|o| o["name"].as_str().unwrap_or("?").to_string())
}

/// 接管账号的数据目录＝默认档案目录本身；其它来源才在 instances/ 下新建。
/// 这条判据钉死「接管不许搬家」——早期 adopt 把用户天天用的档案 rename 进
/// instances/，档案因此离开原位，还原默认还没有退路。
fn instance_data_dir(origin: &str, src: Option<&PathBuf>, instances_dir: &Path, name: &str) -> PathBuf {
    match (origin, src) {
        ("adopt", Some(s)) => s.clone(),
        _ => instances_dir.join(name),
    }
}

/// adopt 只在「真的有一个源目录可接管」时才确认：源为空时压根没东西可认领，
/// 不必多问一句（那种情况 seed_instance 会直接报错，不会偷偷建成空档）。
fn adopt_needs_confirm(origin: &str, src: Option<&PathBuf>, confirmed: Option<bool>) -> bool {
    origin == "adopt" && src.is_some() && confirmed != Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // m1：长等待/网络动作必须走无锁路由；普通落账动作仍持全局锁，别误伤。
    #[test]
    fn lock_free_routing_keeps_long_actions_off_global_lock() {
        assert!(lock_free_action("launch_and_sync", "", &json!({})));
        assert!(lock_free_action("plan_fetch", "", &json!({})));
        assert!(lock_free_action("key_test", "", &json!({})));
        assert!(!lock_free_action("save_meta", "", &json!({})));
        assert!(!lock_free_action("new_instance", "", &json!({})));
    }

    // m1：小爱读数动作本身可无锁，但是否真无锁还要按 app_id 是不是小爱来定（见 service_action）。
    #[test]
    fn xiaoai_read_actions_recognized() {
        assert!(xiaoai_read_action("quota_refresh"));
        assert!(xiaoai_read_action("pull_local"));
        assert!(xiaoai_read_action("fetch_quota"));
        assert!(!xiaoai_read_action("launch"));
        assert!(!xiaoai_read_action("save_meta"));
    }

    #[test]
    fn claude_desktop_rejects_instance_creation_before_any_profile_operation() {
        let state = AppState { proxy: crate::proxy::Proxy::shared() };
        let result = run_action("new_instance", "claude-desktop", "Claude", &json!({"origin":"adopt"}), &state);
        assert_eq!(result["ok"], false);
        assert!(result["msg"].as_str().unwrap().contains("官方客户端管理"));
    }

    #[test]
    fn claude_desktop_data_action_rejects_other_products_and_arbitrary_paths() {
        let state = AppState { proxy: crate::proxy::Proxy::shared() };
        let result = run_action("claude_desktop_open_data", "claude", "", &json!({"path":"C:/Windows"}), &state);
        assert_eq!(result["ok"], false);
        assert!(result["msg"].as_str().unwrap().contains("请选择 Claude 桌面版"));
        assert!(procs::open_native_data_dir("claude").is_err());
    }

    /// 迁移联接（C 盘家目录 → D 盘真实目录）指的是原始档案本身，必须还能被接管；
    /// 只有「换号入口」那种指向 instances/ 的联接才该被挡。WorkBuddy AI 12-01
    /// 报「没有可接管的目录」就是这条判据把迁移联接一起判死了。
    #[test]
    fn seedable_archive_accepts_relocation_link() {
        let root = std::env::temp_dir().join(format!("cockpit-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let real = root.join("real");
        let link = root.join("link");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("login.json"), b"{}").unwrap();
        crate::swap::mklink_junction(&link, &real).expect("夹具：临时联接建不出来");
        assert!(
            crate::registry::is_relocation_link(&link),
            "临时目录里的联接不该落在驾驶舱数据根下面"
        );
        assert!(seedable_archive(&link), "迁移联接指的仍是原始档案，应该能接管");
        assert!(seedable_archive(&real), "普通目录本来就该能接管");
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(!seedable_archive(&empty), "空目录没有东西可接管");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 接管＝原地登记：账号目录必须就是默认档案目录本身，一个字节都不搬。
    #[test]
    fn adopt_never_relocates_the_profile() {
        let inst = PathBuf::from(r"C:\Users\x\.agent-cockpit\instances\qoder-cn");
        let native = PathBuf::from(r"C:\Users\x\AppData\Roaming\com.qodercn.app.stable");
        let src = Some(native.clone());
        assert_eq!(
            instance_data_dir("adopt", src.as_ref(), &inst, "账号2"),
            native,
            "接管的账号不许被挪进 instances/"
        );
        // 复制/空档才是"在 instances/ 下新建一个目录"
        assert_eq!(
            instance_data_dir("copy", src.as_ref(), &inst, "账号3"),
            inst.join("账号3")
        );
        assert_eq!(
            instance_data_dir("fresh", None, &inst, "账号4"),
            inst.join("账号4")
        );
    }

    /// 台账 / AI / 福利 / 反代 / 存储 / 保管箱这些动作跟产品无关，不能被「未选择 Agent」挡住。
    /// 这里只挑空入参下不会写盘、不会联网的动作验，边跑边确认它们落在 app_free 那一侧。
    #[test]
    fn app_free_actions_do_not_need_a_selected_app() {
        let st = AppState {
            proxy: crate::proxy::Proxy::shared(),
        };
        for act in [
            "storage_report", "vault_state", "storage_rollback", "ai_list_models",
            "key_upsert", "key_delete", "key_test", "key_models", "key_fetch_quota",
            "key_probe_models", "key_dedup_scan", "perk_save", "open_invite_link", "proxy_members", "proxy_providers",
            "proxy_provider_upsert", "proxy_provider_delete", "proxy_provider_set_enabled",
            "proxy_models_list",
            "delete_backup", "kill_pids",
            // 快捷方式三连：空入参下 create/remove 都在起 PowerShell 之前就报错回绝，
            // 只验它们被 app_free 接住；status 会真起子进程，不放这儿
            "shell_shortcut_create", "shell_shortcut_remove",
            // 签到这组里只验不打网络的两条：view/refresh 会真去调 agenthub
            "checkin_claim", "checkin_auto",
            // 隐藏/恢复账号只写账号卡记录，空入参也该由这里接住并回一句原因
            "hide_account", "unhide_account",
            // 账号卡页那条同理（不限产品，空入参照样回绝）
            "hide_card", "unhide_card",
            // 订阅套餐：空入参下 view 正常返回，其余三条都在校验阶段就回绝
            "plans_view", "plan_save", "plan_delete", "plan_fetch",
        ] {
            let p = json!({ "action": act });
            assert!(app_free(act, &p, &st).is_some(), "{} 应该被 app_free 接住", act);
        }
        let p = json!({ "action": "junk_clean", "ids": [] });
        assert_eq!(app_free("junk_clean", &p, &st).unwrap()["ok"], json!(false));
        let p = json!({ "action": "key_delete_batch", "ids": [] });
        assert_eq!(app_free("key_delete_batch", &p, &st).unwrap()["ok"], json!(false));
        assert!(app_free("launch", &json!({}), &st).is_none(), "产品动作要交回主分发");
        for url in ["file:///C:/demo.txt", "mailto:test@example.test", "/invite", "邀请码"] {
            assert_eq!(app_free("open_invite_link", &json!({"url":url}), &st).unwrap()["ok"], false);
        }
    }

    #[test]
    fn adopt_is_gated_until_confirmed() {
        let src = Some(PathBuf::from("C:\\Users\\x\\AppData\\Roaming\\WorkBuddy"));
        assert!(
            adopt_needs_confirm("adopt", src.as_ref(), None),
            "没带确认标记时，搬目录的动作必须被拦下来"
        );
        assert!(adopt_needs_confirm("adopt", src.as_ref(), Some(false)));
        assert!(
            !adopt_needs_confirm("adopt", src.as_ref(), Some(true)),
            "用户明确确认过才放行"
        );
        // 没有源目录时 adopt 会退化成空档：不该多问一次
        assert!(!adopt_needs_confirm("adopt", None, None));
        // copy / fresh 不动原档案，一律不需要确认
        let any = Some(PathBuf::from("C:\\Users\\x\\.qoder-cn"));
        assert!(!adopt_needs_confirm("copy", any.as_ref(), None));
        assert!(!adopt_needs_confirm("fresh", None, None));
    }

    /// 手动「测试」的成败判定：qwbridge_test / pawbridge_test 外层 ok 是硬编码 true，
    /// 真结果在 result.ok。这里验的正是「别把桥没起来记成成功」。
    #[test]
    fn probe_ok_prefers_provider_result_over_hardcoded_outer_ok() {
        // 桥没起来：外层 true、result.ok false —— 必须判失败，否则成功率永远 100%
        assert!(!probe_ok(&json!({"ok": true, "result": {"ok": false, "error": "桥没在跑"}})));
        assert!(probe_ok(&json!({"ok": true, "result": {"ok": true, "text": "可用"}})));
        // 老形状：没有 result.ok 时退回外层
        assert!(probe_ok(&json!({"ok": true})));
        assert!(!probe_ok(&json!({"ok": false})));
        // 什么都没有 = 失败（宁可少记一次成功，不虚报成功率）
        assert!(!probe_ok(&json!({})));
    }

    /// 统计键必须和 proxy_models_list 的模型 id 一模一样：`{owner}/{bare_model}`。
    /// 拼错一个前缀，界面就还是会显示「暂无实测」。
    #[test]
    fn probe_stat_key_is_owner_slash_bare_model() {
        assert_eq!(
            probe_stat_key("qoder-cn", "qmodel_38max").as_deref(),
            Some("qoder-cn/qmodel_38max")
        );
        assert_eq!(
            probe_stat_key("trae", "glm-5.3-flash").as_deref(),
            Some("trae/glm-5.3-flash")
        );
        // 带前缀传进来也不会拼成 owner/owner/model
        assert_eq!(
            probe_stat_key("qoder-cn", "qoder-cn/qmodel_38max").as_deref(),
            Some("qoder-cn/qmodel_38max")
        );
        // owner 取 payload.app（qoder / qoder-cn / workbuddy / workbuddy-intl 都在这里）
        assert_eq!(
            probe_stat_key("workbuddy-intl", "claude-sonnet-4").as_deref(),
            Some("workbuddy-intl/claude-sonnet-4")
        );
        // 空 owner / 空 model 不记：别往统计里塞 "/" 这种垃圾键
        assert_eq!(probe_stat_key("", "model"), None);
        assert_eq!(probe_stat_key("qoder", "   "), None);
        assert_eq!(probe_stat_key("qoder", "qoder/"), None);
    }

    /// 11-25 双账号陷阱：官网登录态掉了（need_login）时，降级读本机读出的
    /// mismatch/already_bound 必须被压下来走登录窗口，不许上抛改绑弹窗。
    #[test]
    fn login_gap_hides_machine_mismatch_noise() {
        let mm = json!({"ok": false, "mismatch": true, "msg": "本机登的是别的号"});
        let ab = json!({"ok": false, "already_bound": true});
        assert!(login_gap_overrides_mismatch(&mm, true));
        assert!(login_gap_overrides_mismatch(&ab, true));
        // 官网层不是登录问题（如网络错）时，保持原有 mismatch 语义
        assert!(!login_gap_overrides_mismatch(&mm, false));
        // 本机读成功或普通报错都不受影响
        assert!(!login_gap_overrides_mismatch(&json!({"ok": true}), true));
        assert!(!login_gap_overrides_mismatch(&json!({"ok": false, "msg": "读取失败"}), true));
    }

    /// force 改绑不许把同一个登录态绑到两张卡上（11-25：点「改绑为当前账号」后
    /// 两张卡都显示第二个号的余额）。
    #[test]
    fn force_rebind_cannot_double_bind_one_login() {
        let insts = vec![
            json!({"name": "demo_account_b", "quota_user_id": "u-nick"}),
            json!({"name": "shen1950", "quota_user_id": "u-shen"}),
        ];
        // shen1950 想改绑成 nick 的 uid：被 nick 的卡占着，必须拒
        assert_eq!(
            rebind_target_taken(&insts, "shen1950", "u-nick").as_deref(),
            Some("demo_account_b")
        );
        // 自己卡上已绑的 uid 不算占用
        assert_eq!(rebind_target_taken(&insts, "demo_account_b", "u-nick"), None);
        // 没人绑过的 uid 放行
        assert_eq!(rebind_target_taken(&insts, "shen1950", "u-other"), None);
        // 空 uid 不匹配一堆没绑过的卡
        assert_eq!(rebind_target_taken(&insts, "shen1950", ""), None);
    }
}
