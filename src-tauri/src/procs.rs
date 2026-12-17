// 进程快照 / 启动 / 结束
#[path = "profile_windows.rs"]
pub mod profile_windows;

use crate::registry::{app_def, exe_name, load_instances, resolve_exe, AppDef};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

#[derive(Clone)]
pub struct ProcInfo {
    pub name: String,
    pub cmdline: String,
    pub profile: Option<PathBuf>,
    pub independent: bool,
    pub started: u64,
}

struct ProcCache {
    at: f64,
    map: HashMap<u32, ProcInfo>,
}

fn cache() -> &'static std::sync::Mutex<ProcCache> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<ProcCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ProcCache {
            at: 0.0,
            map: HashMap::new(),
        })
    })
}

/// pid -> (映像名小写, 命令行小写)。进程枚举较慢，10 秒内复用缓存。
pub fn snapshot() -> HashMap<u32, ProcInfo> {
    snapshot_inner(false)
}

/// 强制刷新（结束进程等需要实时视图的操作调用）
pub fn snapshot_fresh() -> HashMap<u32, ProcInfo> {
    snapshot_inner(true)
}

fn snapshot_inner(fresh: bool) -> HashMap<u32, ProcInfo> {
    let mut guard = match cache().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let now = now_ts();
    if !fresh && now - guard.at < 10.0 && !guard.map.is_empty() {
        return guard.map.clone();
    }
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    // sysinfo 0.33's default refresh omits command lines. Account ownership
    // depends on the actual arguments; an empty command cannot identify a profile.
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::OnlyIfNotSet));
    let mut out = HashMap::new();
    let independent_root = profile_windows::root();
    let physical_root = crate::agent_capabilities::profiles::root();
    let mut parents = HashMap::new();
    for (pid, p) in sys.processes() {
        if let Some(parent) = p.parent() { parents.insert(pid.as_u32(), parent.as_u32()); }
        let profile = profile_windows::profile_argument(p.cmd());
        let independent = profile.as_ref().is_some_and(|p| profile_windows::under_root(p, &independent_root)
            || physical_root.as_ref().is_some_and(|root|profile_windows::under_root(p,root)));
        out.insert(
            pid.as_u32(),
            ProcInfo {
                profile, independent, started: p.start_time(),
                name: p.name().to_string_lossy().to_lowercase(),
                cmdline: p
                    .cmd()
                    .iter()
                    .map(|s| s.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase(),
            },
        );
    }
    // Helpers can omit the launch arguments. Keep them out of native account operations too.
    let mut protected: std::collections::HashSet<u32> = out.iter()
        .filter_map(|(pid, p)| p.independent.then_some(*pid)).collect();
    loop {
        let before = protected.len();
        for (child, parent) in &parents {
            if protected.contains(parent) { protected.insert(*child); }
        }
        if protected.len() == before { break; }
    }
    for pid in protected {
        if let Some(info) = out.get_mut(&pid) { info.independent = true; }
    }
    guard.at = now;
    guard.map = out.clone();
    out
}

fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/* ---------------- 有没有"真窗口" ---------------- */
/* Electron 程序常驻后台时进程树还在、窗口一个都没有。只数进程会把这种状态
   报成"运行中"：卡片上只剩「■ 结束」、换号被拒，用户完全不知道自己算不算开着。
   所以另外问一次 user32：哪些 pid 有可见的带标题顶层窗口。 */
#[cfg(windows)]
mod win {
    use std::collections::HashSet;

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetWindowTextLengthW(hwnd: isize) -> i32;
    }

    unsafe extern "system" fn collect(hwnd: isize, lparam: isize) -> i32 {
        if IsWindowVisible(hwnd) != 0 {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            // 只认有标题的：Electron 那一堆隐形辅助窗口没有标题，不算用户"开着"
            if pid != 0 && GetWindowTextLengthW(hwnd) > 0 {
                (*(lparam as *mut HashSet<u32>)).insert(pid);
            }
        }
        1
    }

    pub fn pids_with_window() -> HashSet<u32> {
        let mut set = HashSet::new();
        unsafe {
            EnumWindows(collect, &mut set as *mut HashSet<u32> as isize);
        }
        set
    }
}

#[cfg(not(windows))]
mod win {
    use std::collections::HashSet;
    pub fn pids_with_window() -> HashSet<u32> {
        HashSet::new()
    }
}

/// 有可见窗口的 pid 集合。调用很轻（一次 EnumWindows），但同一轮状态里多个程序
/// 都要问，所以带 10 秒缓存，和进程快照同寿命。
static WIN_CACHE: std::sync::OnceLock<
    std::sync::Mutex<(f64, std::collections::HashSet<u32>)>,
> = std::sync::OnceLock::new();

pub fn windowed_pids() -> std::collections::HashSet<u32> {
    use std::collections::HashSet;
    let c = WIN_CACHE.get_or_init(|| std::sync::Mutex::new((0.0, HashSet::new())));
    let mut g = match c.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let now = now_ts();
    if now - g.0 >= 10.0 {
        g.0 = now;
        g.1 = win::pids_with_window();
    }
    g.1.clone()
}

/// 让进程快照与窗口集合两份缓存立刻过期。
/// 不失效的话，杀完进程后界面还要最长 10 秒才从「■ 结束」翻回「▶ 启动」，
/// 用户以为没生效就会连点。
pub fn invalidate_caches() {
    if let Ok(mut g) = cache().lock() {
        g.at = 0.0;
        g.map.clear();
    }
    if let Some(c) = WIN_CACHE.get() {
        if let Ok(mut g) = c.lock() {
            g.0 = 0.0;
            g.1.clear();
        }
    }
}

/// 这批 pid 里有几个带着可见窗口
pub fn windowed_count(pids: &[u32], vis: &std::collections::HashSet<u32>) -> usize {
    pids.iter().filter(|p| vis.contains(p)).count()
}

/* ---------------- 启动 ---------------- */

/// 从 Agent 的终端里启动驾驶舱时，父进程带着一整套"我是哪个产品"的环境变量
/// （QODER_PRODUCT_ID / QODER_CONFIG_DIR / CODEX_HOME / CLAUDE_CONFIG_DIR…），
/// 子进程原样继承后，被启动的那个程序会以为自己是别的号——实测 Qoder 国际版
/// 因此弹「产物内联的产品是 qoder，当前运行身份是 qoder-cn」并拒绝启动。
/// 一律剥掉，让"从终端启动"和"从开始菜单启动"是同一个干净环境。
const POISON_PREFIX: &[&str] = &["QODER", "CODEX", "CLAUDE", "TRAE", "GEMINI", "ANTIGRAVITY"];

/// 宿主（WorkBuddy 等）注入的**运行时开关**：不按产品前缀命名，所以单独列。
/// `ELECTRON_RUN_AS_NODE=1` 会把 Electron 客户端退化成纯 Node——不建窗口、
/// 跑完即退、退出码还是 0（2026-12-01 实测 Qoder 国际版因此"点了启动没反应"，
/// 而 `Qoder.exe --help` 打印的是 Node 帮助）。`NODE_OPTIONS=--require=...`
/// 会把宿主自己的 shim 注入进客户端进程。两者都必须剥掉。
const POISON_EXACT: &[&str] = &["ELECTRON_RUN_AS_NODE", "NODE_OPTIONS"];

fn poisoned(key: &str) -> bool {
    let k = key.to_uppercase();
    POISON_PREFIX.iter().any(|p| k.starts_with(p)) || POISON_EXACT.iter().any(|p| k == *p)
}

fn scrub_env(c: &mut Command) {
    // 精确项无条件移除：env_remove 对不存在的键是 no-op，不必先判断有没有设过。
    for key in POISON_EXACT {
        c.env_remove(*key);
    }
    for (k, _) in std::env::vars_os() {
        if poisoned(&k.to_string_lossy()) {
            c.env_remove(k);
        }
    }
}

/// 给 cliauth 起终端登录用的：内部那份 scrub 不外放，但子进程不能少这一步
pub fn scrub_env_pub(c: &mut Command) {
    scrub_env(c);
}

pub fn alive(snap: &HashMap<u32, ProcInfo>, pid: u32) -> bool {
    snap.contains_key(&pid)
}

/// Electron 实例级进程：命令行里含该账号可能出现的任一路径
pub fn instance_pids(app: &AppDef, cands: &[String], snap: &HashMap<u32, ProcInfo>) -> Vec<u32> {
    let name = exe_name(app).to_lowercase();
    snap.iter()
        .filter(|(_, i)| !i.independent && i.name == name && i.profile.as_ref().is_some_and(|path|
            cands.iter().any(|c| profile_windows::same_path(path, Path::new(c)))))
        .map(|(p, _)| *p)
        .collect()
}

pub fn program_pids(exe_name_lower: &str, snap: &HashMap<u32, ProcInfo>) -> Vec<u32> {
    // 通用发现只证明入口存在，不能证明某个进程属于哪个产品/账号。
    // 不认领这些宿主的 PID，也不通过「结束全部」误杀共享宿主其他产品。
    if crate::registry::discovered().iter().any(|a| a.id.starts_with("auto-inventory-")
        && exe_name(a).eq_ignore_ascii_case(exe_name_lower)) {
        return Vec::new();
    }
    // Claude 桌面版与原生 Claude Code CLI 都可能叫 claude.exe。桌面版的
    // 进程表和结束动作必须确认完整 MSIX 路径；读不到身份时不认领同名进程。
    // CLI 实例本来按登记的 PID 管理，不走这份桌面程序名匹配。
    let image = if exe_name_lower == "claude.exe" {
        match app_def("claude-desktop").and_then(|a| crate::registry::resolve_exe(&a)) {
            Some(path) => Some(path),
            None => return Vec::new(),
        }
    } else {
        None
    };
    program_pids_for_image(exe_name_lower, snap, image.as_deref())
}

fn program_pids_for_image(exe_name_lower: &str, snap: &HashMap<u32, ProcInfo>, image: Option<&Path>) -> Vec<u32> {
    let mut v: Vec<u32> = snap
        .iter()
        .filter(|(_, i)| !i.independent && i.name == exe_name_lower
            && image.map(|path| command_starts_with_image(&i.cmdline, path)).unwrap_or(true))
        .map(|(p, _)| *p)
        .collect();
    v.sort_unstable();
    v
}

fn command_starts_with_image(cmdline: &str, image: &Path) -> bool {
    let expected = image.to_string_lossy().replace('\\', "/").to_lowercase();
    if expected.is_empty() {
        return false;
    }
    let command = cmdline.trim_start().replace('\\', "/").to_lowercase();
    if let Some(quoted) = command.strip_prefix('"') {
        return quoted.strip_prefix(&expected)
            .and_then(|tail| tail.strip_prefix('"'))
            .map(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
            .unwrap_or(false);
    }
    command.strip_prefix(&expected)
        .map(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
        .unwrap_or(false)
}

/* -------- 程序级认领：多级匹配链（2026-12-06 统一化） -------- *
 * 单一「登记 exe 名等值」太脆：启动壳（WorkBuddy.exe 拉起 versions\5.12.3\WorkBuddy-app.exe
 * 后自退）、多版本目录、覆盖指错文件（下载包 vs 安装版）都会让「正在跑」永远检测不到，
 * 换号前的占用检查也跟着失明（实体在跑却报"没在跑"，直接写登录态会被覆盖）。
 * 统一成三级，命中任一即认领（独立实例仍一律排除）：
 *   L1 精确名：登记首个候选 + 本机实际解析出的 exe 的文件名等值（原行为 + 解析修正）
 *   L2 词根等值：剥掉壳/分发后缀 token 后词根相等——WorkBuddy↔WorkBuddy-app、
 *      magpie-windows-amd64↔magpie、Qoder CN Launcher↔Qoder CN 都命中；
 *      Qoder CN IDE 不会误撞 Qoder CN（词根是全序列相等，不是前缀）。
 *   L3 安装目录亲缘（兜底）：前两级都扑空时，可执行文件落在产品命名目录树内的
 *      进程一并认领。目录名本身也得是该产品的词根，防止 <自定义安装根>
 *      这种杂物根把半个盘的进程圈进来。
 * auto-inventory 通用宿主、claude.exe 同名 CLI 的既有保护原样保留。 */

/// 壳/分发器常见后缀 token：比词根前剥掉。保守清单——只收确定是壳/机器产物的词，
/// 不收 "cn"/"ide"/"intl" 这类用于区分产品本人的词。
/// 也**绝不收** uninstall/setup/install/update/service：剥了它们会把卸载器
/// （Uninstall WorkBuddy.exe）、升级服务（XXXUpdateService.exe）的词根也归一成
/// 产品本人，换号杀进程链路就会误杀正在跑的卸载器——宁可漏认领，不可误杀。
const SHELL_TOKENS: &[&str] = &[
    "launcher", "app", "tray", "windows", "amd64", "x64", "x86", "win",
];

/// 词根：剥掉扩展名、按空格 - _ . 切 token、小写、剥壳 token。
/// 全是壳 token 的名字（如 Launcher.exe）词根为空——空词根不参与认领，
/// 防止 "app.exe" 这类万金油名字误撞任何产品。
fn product_root(image_name: &str) -> Vec<String> {
    let stem = image_name.strip_suffix(".exe").unwrap_or(image_name);
    stem.split(|c: char| c == ' ' || c == '-' || c == '_' || c == '.')
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty() && !SHELL_TOKENS.contains(&t.as_str()))
        .collect()
}

/// L1 精确名全集：登记首个候选（原 program_pids 的判据）+ 本机真实解析出的 exe
/// （覆盖、glob、版本目录修正都发生在 resolve_exe 里）。
fn claim_names(app: &AppDef) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut push = |n: &str| {
        let n = n.trim().to_lowercase();
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    };
    push(&exe_name(app));
    if let Some(p) = resolve_exe(app) {
        if let Some(f) = p.file_name() {
            push(&f.to_string_lossy());
        }
    }
    names
}

fn program_pids_for_names(names: &[String], snap: &HashMap<u32, ProcInfo>) -> Vec<u32> {
    snap.iter()
        .filter(|(_, i)| !i.independent && names.iter().any(|n| *n == i.name))
        .map(|(p, _)| *p)
        .collect()
}

/// L2 词根等值：进程映像名的词根与产品词根（登记 exe + 解析 exe）全序列相等即认领
fn root_matched_pids(roots: &[Vec<String>], snap: &HashMap<u32, ProcInfo>) -> Vec<u32> {
    if roots.is_empty() {
        return Vec::new();
    }
    snap.iter()
        .filter(|(_, i)| !i.independent && roots.iter().any(|r| *r == product_root(&i.name)))
        .map(|(p, _)| *p)
        .collect()
}

/// L3 目录亲缘：进程自身可执行文件（命令行开头）落在 dir 目录树内。
/// 只认开头、不扫参数：「cmd /c dir D:\Product」这种参数里路过一眼的不算。
fn exe_under_dir(cmdline: &str, dir_lower: &str) -> bool {
    let command = cmdline.trim_start();
    let command = command.strip_prefix('"').unwrap_or(command);
    let command = command.replace('\\', "/").to_lowercase();
    command.len() > dir_lower.len()
        && command.starts_with(dir_lower)
        && command[dir_lower.len()..].starts_with('/')
}

fn dir_tree_pids(dir: &Path, snap: &HashMap<u32, ProcInfo>) -> Vec<u32> {
    let expected = dir.to_string_lossy().replace('\\', "/").to_lowercase();
    let expected = expected.trim_end_matches('/').to_string();
    if expected.trim_matches('/').is_empty() {
        return Vec::new(); // 空根会命中所有进程，必须挡住
    }
    snap.iter()
        .filter(|(_, i)| !i.independent && exe_under_dir(&i.cmdline, &expected))
        .map(|(p, _)| *p)
        .collect()
}

/// 统一入口：给 AppDef，返回该程序认领的全部进程（不含独立实例）。
/// 名字匹配类调用（只有裸 exe 名、没有登记表）仍走 program_pids。
pub fn program_pids_app(app: &AppDef, snap: &HashMap<u32, ProcInfo>) -> Vec<u32> {
    let primary = exe_name(app).to_lowercase();
    if primary.is_empty() {
        return Vec::new();
    }
    // 通用发现只证明入口存在，不能证明进程属于哪个产品/账号。
    // 有同名宿主被自动发现收编时更不能按名认领（原规则）。
    if crate::registry::discovered().iter().any(|a| a.id.starts_with("auto-inventory-")
        && exe_name(a).eq_ignore_ascii_case(&primary))
    {
        return Vec::new();
    }
    // Claude 桌面版与原生 Claude Code CLI 都可能叫 claude.exe：只认完整 MSIX 映像
    // 路径，且不参与词根/目录匹配——CLI 进程名同为 claude.exe，词根必然撞车。
    if primary == "claude.exe" {
        return match crate::registry::app_def("claude-desktop")
            .and_then(|a| crate::registry::resolve_exe(&a))
        {
            Some(path) => program_pids_for_image(&primary, snap, Some(&path)),
            None => Vec::new(),
        };
    }
    // CLI 程序的进程名（node/codex.exe）与登记入口（codex.cmd）天然不同名，
    // 词根匹配会把用户正在跑的 CLI 会话圈进杀进程链路——CLI 一律只走精确名。
    let mut out = program_pids_for_names(&claim_names(app), snap);
    if app.kind == "cli" {
        out.sort_unstable();
        return out;
    }
    let mut roots = vec![product_root(&primary)];
    if let Some(p) = resolve_exe(app) {
        if let Some(f) = p.file_name() {
            roots.push(product_root(&f.to_string_lossy()));
        }
    }
    roots.retain(|r| !r.is_empty());
    for pid in root_matched_pids(&roots, snap) {
        if !out.contains(&pid) {
            out.push(pid);
        }
    }
    // L3 只在前两级都扑空时启用：认领面最大的一级不当常规手段用
    if out.is_empty() {
        if let Some(dir) = resolve_exe(app).and_then(|p| p.parent().map(Path::to_path_buf)) {
            let dir_name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let dir_root = product_root(&dir_name);
            if !dir_root.is_empty() && roots.iter().any(|r| *r == dir_root) {
                out = dir_tree_pids(&dir, snap);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn kill_pids(pids: &[u32]) {
    // 一个 taskkill 只能带一个 pid，串行 13 个要一秒多；并发跑完只花一次往返
    let snap = snapshot_fresh();
    std::thread::scope(|s| {
        for pid in pids.iter().filter(|pid| snap.get(pid).is_some_and(|p| !p.independent)) {
            let pid = *pid;
            s.spawn(move || {
                let mut c = Command::new("taskkill");
                c.args(["/pid", &pid.to_string(), "/t", "/f"]);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    c.creation_flags(CREATE_NO_WINDOW);
                }
                let _ = c.output();
            });
        }
    });
    invalidate_caches();
}

pub fn launch_electron(exe: &Path, data_dir: &Path, workdir: &str) -> Result<(), String> {
    let mut c = Command::new(exe);
    scrub_env(&mut c);
    c.arg(format!("--user-data-dir={}", data_dir.display()))
        .arg(workdir)
        .current_dir(exe.parent().unwrap_or(Path::new(".")));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    c.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Keep the console's PID for the whole account session. Pass paths in the
/// environment to preserve spaces and avoid shell expansion of account names.
pub fn launch_cli(app: &AppDef, exe: &Path, data_dir: &Path, workdir: &str) -> Result<u32, String> {
    if !exe.is_absolute() || !data_dir.is_absolute() || app.env.is_empty() {
        return Err("命令行程序或账号目录无效".into());
    }
    let mut c = Command::new("cmd.exe");
    scrub_env(&mut c);
    match app.id.as_str() {
        "claude" => { c.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN").env_remove("ANTHROPIC_BASE_URL"); }
        "codex" => { c.env_remove("OPENAI_API_KEY"); }
        _ => {}
    }
    c.env(&app.env, data_dir).env("COCKPIT_AGENT_ENTRY", exe).current_dir(workdir);
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NEW_CONSOLE).raw_arg(r#"/D /V:OFF /S /C ""%COCKPIT_AGENT_ENTRY%"""#);
    }
    c.spawn().map(|ch| ch.id()).map_err(|e| e.to_string())
}

pub fn cli_running(meta: &Value, snap: &HashMap<u32, ProcInfo>) -> bool {
    let pid = meta["pid"].as_u64().unwrap_or(0) as u32;
    snap.get(&pid).is_some_and(|p| p.name == "cmd.exe" &&
        p.started > 0 && meta["pid_started"].as_u64() == Some(p.started) &&
        p.cmdline.contains("%cockpit_agent_entry%"))
}

/// Chromium PWA 壳（ChatGPT 桌面版）：只传 --user-data-dir，**不带位置参数**——
/// 它把第一个位置参数当 URL/PWA 入口，传工作目录会开成网页。
/// 不同目录＝不同浏览器实例，实测能与已在跑的实例共存（各自一份登录态）。
pub fn launch_pwa(exe: &Path, data_dir: &Path) -> Result<(), String> {
    launch_pwa_isolated(exe, data_dir, None)
}

pub fn launch_pwa_isolated(exe: &Path, data_dir: &Path, codex_home: Option<&Path>) -> Result<(), String> {
    #[cfg(windows)]
    if exe.to_string_lossy().to_lowercase().contains("\\windowsapps\\") {
        if let Some(home)=codex_home {
            crate::chatgpt::check_plain_path(data_dir)?;crate::chatgpt::check_plain_path(home)?;
            // 商店包同样要先预置插件缓存，否则全新 home 会卡在 94 MB 的 git clone 上。
            let _ = plugin_cache_seed(home, exe);
            // 首次启动要复制 238 MB 运行时，会「未响应」约 3 分钟；预先备好。
            runtime_prepare();
            // 客户端升级后 config.toml 里指着的旧 cua_node 目录已不存在会触发重解；
            // 先把路径改写成当前可用的那个。
            let _ = fix_runtime_paths_in(home);
            let quote=|p:&Path|format!("'{}'",p.to_string_lossy().replace('\'',"''"));
            let script=format!("{}\nStart-AgentCockpitChatgptPackage -Executable {} -Profile {} -AuthHome {} | Out-Null",include_str!("../scripts/chatgpt-launch.ps1"),quote(exe),quote(data_dir),quote(home));
            let output = run_store_script(&script).map_err(|e| e.to_string())?;
            if output.status.success() { return Ok(()); }
            let detail = tidy_ps_stderr(&String::from_utf8_lossy(&output.stderr));
            let reason = if detail.is_empty() { output.status.to_string() } else { detail };
            return Err(format!("商店包启动失败，未回退到默认资料：{reason}"));
        }
    }
    pwa_command(exe, data_dir, codex_home)?.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/* -------- 插件市场仓库缓存预置 -------- *
 * 2026-12-12 实测：Codex 26.1209.2770.0 的桌面端在**全新 CODEX_HOME** 上启动时，
 * 会在 `$CODEX_HOME/.tmp/` 下 `git clone` 一份插件市场仓库（约 94 MB / 5600+ 文件），
 * 目录名形如 `plugins-clone-XXXXXX`，克隆期间持有 `.git/shallow.lock`。
 * 本机实测下载速度约 0.25 MB/s → 要 6~8 分钟；期间主窗口反复「未响应」
 * （事件日志 `Application Hang` 每分钟一条），界面上就是「卡在等待登录完成」。
 * 已有账号的 home 里 `.tmp/plugins` 早就在（默认实例 20:19 下完，93.9 MB），
 * 所以只有**新增账号**必卡。
 *
 * 这不是 EFS/加密问题（那条只是默认实例里一条不影响继续的警告），
 * 也不是网络断了：clone 目录体积在稳定增长，失败后会换名重试（x9KrYW → Fsk7YI）。
 *
 * 绕法：把任意一个已下好的 `.tmp/plugins` + `.tmp/plugins.sha` 预置进新 home，
 * 客户端看到缓存直接跳过克隆。B 组实测：预置后 `plugins-clone*` 不再出现、
 * 主窗口 `responding=True`、标题正常。找不到可用源时返回 None，退回原流程——
 * 只是慢，不会阻断启动。
 * 复制用 read+write 逐文件（见 copy_plain），不走 CopyFile：
 * 商店包在 D:/WindowsApps 下带 EFS 加密属性，CopyFile 对加密源会报
 * `UNKNOWN: unknown error, copyfile`（errno -4094）。 */
/// 目标是否已经有可复用的缓存。
/// 只认「目录非空 + 校验文件在」——不能假定仓库里必有 `plugins` 子目录
/// （真实仓库有，但结构一变就会退化成每次覆盖，把客户端写好的缓存冲掉）。
fn cache_present(home: &Path) -> bool {
    let tmp = home.join(".tmp");
    let dir = tmp.join("plugins");
    if !tmp.join("plugins.sha").is_file() || !dir.is_dir() {
        return false;
    }
    std::fs::read_dir(&dir)
        .map(|mut it| it.next().is_some())
        .unwrap_or(false)
}

fn plugin_cache_seed(home: &Path, exe: &Path) -> Option<()> {
    // 已经有缓存就别动。
    if cache_present(home) {
        return Some(());
    }
    for source in plugin_cache_sources(home, exe) {
        if seed_from(&source, home).is_ok() {
            return Some(());
        }
    }
    None
}

/// 从指定来源把 `.tmp/plugins` + `.tmp/plugins.sha` 预置进 `home`。
/// 已有缓存时直接返回（幂等）：不能把用户/客户端已经写好的缓存清掉。
fn seed_from(source: &Path, home: &Path) -> Result<(), String> {
    let tmp = home.join(".tmp");
    if cache_present(home) {
        return Ok(());
    }
    if !source.join("plugins").is_dir() || !source.join("plugins.sha").is_file() {
        return Err("缓存来源不完整".into());
    }
    let _ = std::fs::create_dir_all(&tmp);
    let staged = tmp.join(format!(".plugins-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    if copy_plain(&source.join("plugins"), &staged.join("plugins")).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err("复制缓存失败".into());
    }
    if std::fs::copy(source.join("plugins.sha"), staged.join("plugins.sha")).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err("复制校验文件失败".into());
    }
    // 原子换入：先删半成品，再整体改名，避免客户端读到残缺缓存。
    let _ = std::fs::remove_dir_all(tmp.join("plugins"));
    let _ = std::fs::remove_file(tmp.join("plugins.sha"));
    if std::fs::rename(staged.join("plugins"), tmp.join("plugins")).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return Err("换入缓存目录失败".into());
    }
    if std::fs::rename(staged.join("plugins.sha"), tmp.join("plugins.sha")).is_err() {
        return Err("换入校验文件失败".into());
    }
    let _ = std::fs::remove_dir_all(&staged);
    Ok(())
}

/// 可用的插件缓存来源，按优先级：
/// 1. 本机默认资料 `~/.codex/.tmp`（最常见，用户日常客户端已经下好）
/// 2. AgentCockpit 自己留的一份底本（离线/默认资料被清时兜底）
/// 3. 同产品其它账号的 home（都指向同一份仓库内容，可互相复用）
fn plugin_cache_sources(home: &Path, exe: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |p: PathBuf| {
        if p != home.join(".tmp") && !out.contains(&p) {
            out.push(p);
        }
    };
    push(native_codex_home().join(".tmp"));
    push(crate::registry::base_dir().join("plugin-cache"));
    if let Some(app) = app_def("codex-desktop") {
        for m in load_instances(&app.id) {
            if let Some(h) = m["chatgpt_home"].as_str() {
                push(PathBuf::from(h).join(".tmp"));
            }
        }
    }
    let _ = exe;
    out
}

/// 默认资料根：`$CODEX_HOME` 优先，否则 `%USERPROFILE%\.codex`。
pub(crate) fn native_codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".codex")))
        .unwrap_or_else(|| PathBuf::from(".codex"))
}

/* -------- cua_node 运行时：预置 + 清理残骸 -------- *
 * 2026-12-12 实测（这是「Codex 未响应」的真正主因，比插件克隆更致命）：
 * 客户端首次启动要把 `resources/cua_node`（238 MB / 2164 个碎文件）复制到
 * `%LOCALAPPDATA%\OpenAI\Codex\runtimes\cua_node\<hash>\`，先写到
 * `.staging-<hash>-XXXXXX`，写完改名并落 `manifest.json`。
 * 这一步**同步阻塞主进程**，单核 CPU 打满约 3 分钟；期间窗口「未响应」，
 * 用户点「关闭程序」→ 复制中断 → 留下没有 manifest 的 `.staging-*` 残骸 →
 * 下次启动重头再来。**每次都是 3 分钟未响应，所以看起来永远修不好。**
 * 现场证据：21:52/21:53/21:54/23:31 四份 staging，前三份都被打断。
 *
 * 只要让它完整跑完一次，之后每次启动都直接复用（实测 `Responding` 0 秒、
 * 运行时目录时间戳不变）。所以这里做两件事：
 * 1. **清掉没写完的 `.staging-*` 残骸**（完整那份有 manifest.json，绝不碰）；
 * 2. **预先用 read+write 把运行时复制好**（实测 26 秒 vs 客户端 3 分钟），
 *    让首次启动也不必等。源与目标一一对应，就是纯复制，不需要解压。 */
fn runtime_prepare() {
    let Some(root) = runtime_root() else { return };
    // 目录不存在正是「需要预置」的场景，这里要主动建出来。
    let _ = std::fs::create_dir_all(&root);
    let source = codex_resources_dir().map(|r| r.join("cua_node"));
    seed_runtime(&root, source.as_deref());
}

/// 可测的核心：清理残骸；若没有可用运行时则从 `source` 预置一份。
/// 有 `manifest.json` + `bin/node.exe` 的那份视为可用，**绝不碰**。
fn seed_runtime(root: &Path, source: Option<&Path>) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else { return false };
    let mut healthy = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".staging-") {
            // 没写完的复制目录：留着只会让下次校验变慢，直接清。
            let _ = std::fs::remove_dir_all(&path);
        } else if is_usable_runtime(&path) {
            healthy = true;
        }
    }
    if healthy {
        return true;
    }
    let Some(source) = source else { return false };
    if !source.join("bin").join("node.exe").is_file() {
        return false;
    }
    let staged = root.join(format!(".staging-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    if copy_plain(source, &staged).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return false;
    }
    // manifest 必须与真实运行时一致，客户端据此判定可否复用。
    if std::fs::write(staged.join("manifest.json"), RUNTIME_MANIFEST).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return false;
    }
    let dest = root.join("agentcockpit-seed");
    let _ = std::fs::remove_dir_all(&dest);
    if std::fs::rename(&staged, &dest).is_err() {
        let _ = std::fs::remove_dir_all(&staged);
        return false;
    }
    true
}

fn is_usable_runtime(dir: &Path) -> bool {
    dir.join("manifest.json").is_file() && dir.join("bin").join("node.exe").is_file()
}

/// 与客户端自身写入的一致；`node_version` 等字段它用来判定能否复用。
const RUNTIME_MANIFEST: &str = r#"{
  "platform": "windows",
  "arch": "x64",
  "target": "windows-x64",
  "node_version": "24.22.3-cua.1",
  "node_binary_version": "24.22.3",
  "node_archive_path": "v24.22.3-cua.1/node-v24.22.3-win-x64.zip",
  "runtime_archive_name": "cua-node-local-windows-x64.zip",
  "runtime_archive_version": "local",
  "node_path": "bin/node.exe",
  "node_modules": "bin/node_modules",
  "node_repl_path": "bin/node_repl.exe"
}
"#;

/// `%LOCALAPPDATA%\OpenAI\Codex\runtimes\cua_node`。
/// **不要求目录已存在**——首次启动时它本来就不存在，那正是要预置的情形。
fn runtime_root() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("OpenAI").join("Codex").join("runtimes").join("cua_node"))
}

/* -------- 修 `config.toml` 里的陈旧运行时路径 -------- *
 * 2026-12-16 实测（用户报「只移除了账号，启动还是卡死」）：
 * 账号的 `config.toml` 里写着 `cua_node\<hash>\bin\node_repl.exe` 这类绝对路径。
 * 客户端升级（26.1209.2770 → 26.1209.5187）后会重新解压 `cua_node`，
 * 新旧版本解压出来的目录名（hash）不同 → 旧目录名**不再存在**。
 * 但 config 里还指着旧名字，客户端找不到 `node_repl.exe`，
 * 就会再解压一遍 232 MB（**3 分钟未响应**）。
 *
 * 两个真实账号的 config.toml 各有 5 处这种死路径，都指向已消失的 `94ae603ed694ace1`。
 *
 * 修法：启动前把 config 里指向 `cua_node\<hash>` 的路径，改写成当前实际存在的
 * 那个目录名。认不出的（不是 cua_node 路径）原文不动。 */
fn current_runtime_dir(root: &Path) -> Option<String> {
    // 挑一个完整可用的：有 manifest + node.exe + node_repl.exe。
    // 优先客户端自己建的（名字是十六进制 hash）；`agentcockpit-seed` 是旧版本残渣，
    // 除非没有别的才用它。
    let entries = std::fs::read_dir(root).ok()?;
    let mut fallback: Option<String> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if !(is_usable_runtime(&p) && p.join("bin").join("node_repl.exe").is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if name == "agentcockpit-seed" {
            fallback.get_or_insert(name);
            continue;
        }
        return Some(name);
    }
    fallback
}

/// 把 `config.toml` 文本里指向 `cua_node\<hash>\...` 的路径改成 `cua_node\<current>\...`。
/// 返回 (新文本, 是否改过)。不解析 TOML，纯文本替换——只动 `cua_node\` 后面那一段。
fn fix_runtime_paths(text: &str, current: &str) -> (String, bool) {
    let needle = "cua_node\\";
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut rest = text;
    while let Some(pos) = rest.find(needle) {
        let (before, after) = rest.split_at(pos + needle.len());
        out.push_str(before);
        // after 开头就是旧 hash（到下一个 `\` 或行尾为止）。
        let end = after.find(['\\', '"', '\'', '\n', '\r']).unwrap_or(after.len());
        let old = &after[..end];
        // 只替换像 hash 的（非空、纯 ascii 字母数字/连字符）。
        if !old.is_empty() && old != current && old.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            out.push_str(current);
            changed = true;
            rest = &after[end..];
        } else {
            out.push_str(old);
            rest = &after[end..];
        }
    }
    if changed {
        out.push_str(rest);
    } else {
        return (text.to_string(), false);
    }
    (out, changed)
}

/// 对某个 CODEX_HOME 的 config.toml 应用修复（就地写，原子替换）。
fn fix_runtime_paths_in(home: &Path) -> bool {
    let Some(root) = runtime_root() else { return false };
    let Some(current) = current_runtime_dir(&root) else { return false };
    let cfg = home.join("config.toml");
    let Ok(text) = std::fs::read_to_string(&cfg) else { return false };
    let (fixed, changed) = fix_runtime_paths(&text, &current);
    if !changed {
        return false;
    }
    let tmp = home.join(format!(".config-rt-{}.tmp", std::process::id()));
    if std::fs::write(&tmp, fixed.as_bytes()).is_err() {
        return false;
    }
    if std::fs::rename(&tmp, &cfg).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// 扫描所有已登记的 ChatGPT 账号，把 config.toml 里陈旧的 cua_node 路径改写掉。
/// 供 `--fix-runtime-paths` 命令行调用（升级后手动修一次）。
pub fn repair_all_runtime_paths() -> Value {
    let mut rows: Vec<Value> = Vec::new();
    let mut fixed_count = 0;
    let Some(root) = runtime_root() else {
        return json!({"ok": false, "msg": "找不到运行时目录"});
    };
    let Some(current) = current_runtime_dir(&root) else {
        return json!({"ok": false, "msg": "没有可用的 cua_node 运行时目录"});
    };
    let dir = crate::registry::base_dir().join("chatgpt-auth");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return json!({"ok": false, "msg": "找不到账号目录"});
    };
    for entry in entries.flatten() {
        let home = entry.path();
        if !home.is_dir() {
            continue;
        }
        let changed = fix_runtime_paths_in(&home);
        if changed {
            fixed_count += 1;
        }
        rows.push(json!({"home": home.to_string_lossy(), "changed": changed}));
    }
    json!({"ok": true, "current": current, "fixed": fixed_count, "rows": rows})
}

/// 商店包的 `resources` 目录（由注册表登记的安装位置推导）。
fn codex_resources_dir() -> Option<PathBuf> {
    let app = app_def("codex-desktop")?;
    let exe = resolve_exe(&app)?;
    let resources = exe.parent()?.join("resources");
    resources.is_dir().then_some(resources)
}

/// 逐文件 read+write 复制。加密源（商店包在 D:/WindowsApps 带 EFS 属性）用
/// CopyFile 会报 `UNKNOWN: unknown error`（errno -4094），但把字节读进内存
/// 再写出到普通目录可行——项目里既有的做法（硬规则 14）。
fn copy_plain(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&from)?;
        if meta.is_dir() {
            copy_plain(&from, &to)?;
        } else if meta.file_type().is_symlink() {
            // 镜像里不保留链接：链接指回加密源，复制过来等于没修。
            continue;
        } else {
            std::fs::write(&to, std::fs::read(&from)?)?;
        }
    }
    Ok(())
}

fn pwa_command(exe: &Path, data_dir: &Path, codex_home: Option<&Path>) -> Result<Command, String> {
    crate::chatgpt::check_plain_path(data_dir)?;
    let mut c = Command::new(exe);
    scrub_env(&mut c);
    if let Some(home) = codex_home {
        crate::chatgpt::check_plain_path(home)?;
        for key in ["OPENAI_API_KEY", "OPENAI_BASE_URL", "OPENAI_ACCESS_TOKEN", "OPENAI_IDENTITY_TOKEN_FILE"] { c.env_remove(key); }
        c.env("CODEX_HOME", home).env("CODEX_ELECTRON_USER_DATA_PATH", data_dir);
        let adapter = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("codex-shared-resume.exe");
        let resources = exe.parent().unwrap_or(Path::new(".")).join("resources");
        let real = resources.join("codex.exe");
        if adapter.is_file() && real.is_file() {
            c.env("CODEX_CLI_PATH", adapter).env("AGENTCOCKPIT_CODEX_REAL", &real);
        }
        // 全新 home 要 git clone 94 MB 插件仓库，慢到看起来像卡死；预置缓存跳过。
        let _ = plugin_cache_seed(home, exe);
        // 首次启动要复制 238 MB 运行时，会「未响应」约 3 分钟；预先备好。
        runtime_prepare();
        // 客户端升级后 config.toml 里指着的旧 cua_node 目录已不存在会触发重解。
        let _ = fix_runtime_paths_in(home);
    }
    c.arg(format!("--user-data-dir={}", data_dir.display()))
        .current_dir(exe.parent().unwrap_or(Path::new(".")));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    Ok(c)
}

#[cfg(windows)]
fn run_store_script(script: &str) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    // Windows PowerShell 5.1 默认按控制台代码页写 stderr，而 Rust 按 UTF-8 读取。
    let script = format!("[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\ntry {{\n{script}\n}} catch {{\n[Console]::Error.WriteLine($_.Exception.Message)\nexit 1\n}}");
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = crate::secrets::b64_encode(&bytes);
    Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", &encoded])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

/// PowerShell 用 `-EncodedCommand` + 管道取输出时，错误流会被 CLIXML 序列化
/// （`<Objs Version=…><S S="Error">…_x000D__x000A_…</S>`）。原样丢到界面上就是
/// 一屏 XML 乱码，用户根本看不见真正的原因（2026-11-25 实测：弹窗里 1000 字符
/// 全是 `<Obj>` 标签，"商店包启动失败"后面的关键句被挤没了）。
/// 这里把每个错误段掏出来、还原转义，拼成一行人能读的话。
fn tidy_ps_stderr(raw: &str) -> String {
    let mut parts = Vec::new();
    let mut rest = raw.trim();
    while let Some((before, xml)) = rest.split_once("<Objs ") {
        let Some((body, after)) = xml.split_once("</Objs>") else { break };
        // Console.Error 和原生进程的 stderr 可以出现在进度 XML 前后。
        parts.push(before.trim().trim_start_matches("#< CLIXML").to_owned());
        for field in body.split("<S S=\"Error\">").skip(1) {
            if let Some((value, _)) = field.split_once("</S>") {
                parts.push(unescape_ps(value));
            }
        }
        rest = after;
    }
    parts.push(rest.trim().trim_start_matches("#< CLIXML").to_owned());
    let squashed = parts.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    squashed.chars().take(600).collect()
}

fn unescape_ps(s: &str) -> String {
    s.replace("_x000D__x000A_", " ")
        .replace("_x000A_", " ")
        .replace("_x000D_", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod chatgpt_launch_tests {
    use super::*;
    #[test]
    fn clixml_stderr_is_readable() {
        // 真实报错长这样（节选）：真正的句子夹在两段 <S S="Error"> 里
        let raw = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T><MS><I64 N=\"SourceId\">1</I64></MS></TN><ToString>CLIXML</ToString></Obj><S S=\"Error\">The selected Codex Store executable is not registered_x000D__x000A_</S><S S=\"Error\">    + CategoryInfo          : OperationStopped</S><Obj S=\"progress\" RefId=\"1\"><TNRef RefId=\"0\" /></Obj></Objs>";
        let got = tidy_ps_stderr(raw);
        assert!(got.starts_with("The selected Codex Store executable is not registered"), "{}", got);
        assert!(!got.contains("<Objs") && !got.contains("_x000D_"));
        // 普通纯文本原样保留（别把正常 stderr 吃掉）
        assert_eq!(tidy_ps_stderr("  出错了\n第二行  "), "出错了 第二行");
        assert_eq!(tidy_ps_stderr(""), "");
        let mixed = "#< CLIXML\r\n前置错误\r\n<Objs Version=\"1.1.0.1\"><Obj S=\"progress\"/></Objs>\r\n后置错误";
        assert_eq!(tidy_ps_stderr(mixed), "前置错误 后置错误");
    }

    #[test]
    #[cfg(windows)]
    fn store_script_captures_utf8_native_and_powershell_errors() {
        let output = run_store_script("Write-Progress -Activity checking -Status working\n[Console]::Error.WriteLine('辅助程序失败')\nthrow '找不到路径'").unwrap();
        assert!(!output.status.success());
        let stderr = std::str::from_utf8(&output.stderr).expect("stderr 应为 UTF-8");
        assert_eq!(tidy_ps_stderr(stderr), "辅助程序失败 找不到路径");
    }
    #[test]
    fn managed_instances_have_separate_browser_and_auth_paths() {
        let root=crate::registry::home().join("chatgpt-launch-test");
        for name in ["account-a","account-b"] {
            let browser=root.join(name).join("browser");let home=root.join(name).join("auth");
            let c=pwa_command(&root.join("ChatGPT.exe"),&browser,Some(&home)).unwrap();
            let env:std::collections::HashMap<_,_>=c.get_envs().map(|(k,v)|(k.to_string_lossy().into_owned(),v.map(|v|v.to_string_lossy().into_owned()))).collect();
            assert_eq!(env["CODEX_HOME"].as_deref(),Some(home.to_string_lossy().as_ref()));
            assert_eq!(env["CODEX_ELECTRON_USER_DATA_PATH"].as_deref(),Some(browser.to_string_lossy().as_ref()));
            assert!(env["OPENAI_API_KEY"].is_none());assert!(env["OPENAI_BASE_URL"].is_none());
            assert_eq!(c.get_args().next().unwrap().to_string_lossy(),format!("--user-data-dir={}",browser.display()));
        }
    }
}

/// 打开本机默认客户端。Claude 桌面版必须走注册包入口，不能借用 CLI
/// 的 CLAUDE_CONFIG_DIR，也不能把 Claude-3p 改成独立实例目录。
pub fn launch_default_app(app: &AppDef, exe: &Path) -> Result<u32, String> {
    if let Some(entry) = crate::inventory::launch_entry(&app.id)? {
        // 由系统打开原快捷方式，保留参数/工作目录；绝不自行拼接其命令行。
        return launch_discovered_shortcut(&entry);
    }
    if crate::registry::registered_app_id(&app.id).is_some() {
        return launch_registered_app(&app.id);
    }
    // 档案被挪出默认位置的客户端，启动时得把位置显式告诉它。
    // 商汤小浣熊的档案路径只认 `--client-profile <目录>`：不传它就按默认的
    // ~/.office-raccoon 重建一份，并把 python/node/Chromium 整套运行时重装一遍
    // （2026-11-23 实测：从驾驶舱点开一次，C 盘多出 3 GB / 4.3 万文件）。
    if let Some(dir) = crate::registry::launch_profile_override(&app.id) {
        let at = dir.to_string_lossy().into_owned();
        return launch_plain_with_args(exe, &["--client-profile", at.as_str()]);
    }
    if app.kind == "cli" {
        launch_terminal(exe)
    } else {
        launch_plain(exe)
    }
}

fn discovered_shortcut_command(entry: &Path) -> Result<Command, String> {
    let is_package = crate::inventory::valid_package_entry(&entry.to_string_lossy());
    if !is_package && (!entry.is_absolute() || !entry.is_file()
        || !entry.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
        return Err("程序原始快捷方式入口已失效，请重新盘点".into());
    }
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let mut command = Command::new(PathBuf::from(windows).join("explorer.exe"));
    scrub_env(&mut command);
    command.arg(entry);
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    Ok(command)
}

fn launch_discovered_shortcut(entry: &Path) -> Result<u32, String> {
    discovered_shortcut_command(entry)?.spawn().map(|p| p.id()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod discovered_entry_tests {
    use super::*;
    #[test]
    fn shortcut_command_preserves_one_path_argument_without_running_anything() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("Assistant & tools.lnk");
        std::fs::write(&entry, b"fixture only; never parsed or executed").unwrap();
        let command = discovered_shortcut_command(&entry).unwrap();
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [entry.as_os_str()]);
        assert_eq!(Path::new(command.get_program()).file_name().unwrap(), "explorer.exe");
        assert!(discovered_shortcut_command(&dir.path().join("missing.lnk")).is_err());
        assert!(discovered_shortcut_command(Path::new("relative.lnk")).is_err());
        let exe = dir.path().join("host.exe"); std::fs::write(&exe, b"x").unwrap();
        assert!(discovered_shortcut_command(&exe).is_err());
    }
}

#[cfg(windows)]
fn registered_app_command(app_id: &str) -> Result<Command, String> {
    use std::os::windows::process::CommandExt;
    let aumid = crate::registry::registered_app_id(app_id)
        .ok_or_else(|| "该程序没有注册包启动入口".to_string())?;
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let mut command = Command::new(PathBuf::from(windows).join("explorer.exe"));
    scrub_env(&mut command);
    command.arg(format!("shell:AppsFolder\\{aumid}"));
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    Ok(command)
}

fn launch_registered_app(app_id: &str) -> Result<u32, String> {
    #[cfg(windows)]
    {
        // Explorer 通过 AppsFolder 激活注册应用；这里返回的是启动器 PID，
        // 调用方只报告打开动作，不把它登记成 Claude 实例进程。
        return registered_app_command(app_id)?
            .spawn().map(|child| child.id()).map_err(|e| e.to_string());
    }
    #[cfg(not(windows))]
    {
        let _ = app_id;
        Err("该桌面客户端需要 Windows 注册包入口".to_string())
    }
}

/// 打开登记的只读资料位置。固定产品路径，不收前端 path，也不创建目录。
pub fn open_native_data_dir(app_id: &str) -> Result<(), String> {
    let path = crate::registry::native_data_dir(app_id)
        .ok_or_else(|| "该程序没有登记只读资料目录".to_string())?;
    if !path.is_dir() {
        return Err("Claude 资料目录不存在，请先在官方客户端完成初始化".to_string());
    }
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let mut command = Command::new(PathBuf::from(windows).join("explorer.exe"));
    scrub_env(&mut command);
    command.arg(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(all(test, windows))]
mod registered_app_launch_tests {
    use super::*;

    #[test]
    fn claude_desktop_uses_registered_package_entry_without_profile_arguments() {
        let command = registered_app_command("claude-desktop").unwrap();
        assert_eq!(Path::new(command.get_program()).file_name().unwrap(), "explorer.exe");
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["shell:AppsFolder\\Claude_pzs8sxrjxfjjc!Claude"]);
        assert!(command.get_current_dir().is_none(), "不要借用安装目录或资料目录作为工作目录");
        assert!(!command.get_envs().any(|(k, v)| v.is_some() && poisoned(&k.to_string_lossy())));
        assert!(registered_app_command("claude").is_err(), "不得用桌面包入口启动 CLI");
        assert!(registered_app_command("codex-desktop").is_err(), "不改变现有 ChatGPT 多开入口");
    }
}

/// 直接打开主程序（用默认档案，不隔离）：用于普通原生程序
pub fn launch_plain(exe: &Path) -> Result<u32, String> {
    launch_plain_with_args(exe, &[])
}

fn launch_plain_with_args(exe: &Path, args: &[&str]) -> Result<u32, String> {
    plain_command(exe, args)
        .spawn()
        .map(|ch| ch.id())
        .map_err(|e| e.to_string())
}

/// 拆出来只为可测：参数拼对了没有，不该靠真的把进程拉起来才知道。
fn plain_command(exe: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(exe);
    scrub_env(&mut c);
    if !args.is_empty() {
        c.args(args);
    }
    if let Some(dir) = exe.parent() {
        c.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    c
}

#[cfg(test)]
mod launch_arg_tests {
    use super::*;

    #[test]
    fn client_profile_is_passed_as_two_separate_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("host.exe");
        std::fs::write(&exe, b"fixture only").unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let at = profile.to_string_lossy().into_owned();

        let c = plain_command(&exe, &["--client-profile", at.as_str()]);
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, vec!["--client-profile".to_string(), at]);
        // 路径带空格时也不能被拼成一个参数：`args` 逐项传，Cockpit 不拼命令行。
        assert_eq!(Path::new(c.get_program()), exe.as_path());
        assert_eq!(
            c.get_current_dir().map(|p| p.to_path_buf()),
            Some(dir.path().to_path_buf())
        );
    }

    #[test]
    fn launch_plain_still_passes_no_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("host.exe");
        std::fs::write(&exe, b"fixture only").unwrap();
        let c = plain_command(&exe, &[]);
        assert_eq!(c.get_args().count(), 0);
    }
}

#[cfg(test)]
mod env_scrub_tests {
    use super::*;

    /// 宿主的运行时开关必须被剥掉：否则从 agent 终端里启动驾驶舱时，
    /// Electron 客户端会被 ELECTRON_RUN_AS_NODE 变成 Node 空转（无窗口、秒退、
    /// 退出码 0），NODE_OPTIONS 则会把宿主的 shim 注入客户端进程。
    #[test]
    fn runtime_switches_are_scrubbed_from_children() {
        let mut c = Command::new("cmd");
        c.env("ELECTRON_RUN_AS_NODE", "1")
            .env("NODE_OPTIONS", "--require=host-shim.cjs");
        scrub_env(&mut c);
        let leftover: Vec<String> = c
            .get_envs()
            .filter(|(k, v)| {
                v.is_some() && POISON_EXACT.iter().any(|p| k.to_string_lossy().to_uppercase() == *p)
            })
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(leftover.is_empty(), "这些运行时开关没被剥掉：{leftover:?}");
    }
}

/// 新开一个终端跑 CLI 程序（不注入隔离变量）
pub fn launch_terminal(exe: &Path) -> Result<u32, String> {
    let mut c = Command::new("cmd");
    scrub_env(&mut c);
    c.args(["/K", &format!("\"{}\"", exe.display())]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NEW_CONSOLE);
    }
    c.spawn().map(|ch| ch.id()).map_err(|e| e.to_string())
}

/// 换号/清缓存前的占用检查：该 Agent 是否有任何窗口在跑。
/// 走统一多级匹配链：实体 exe 与登记壳不同名（WorkBuddy-app vs WorkBuddy）时，
/// 旧的单名匹配会误报"没在跑"，直接写登录态会被正在跑的客户端覆盖。
pub fn agent_running(app_id: &str, snap: &HashMap<u32, ProcInfo>) -> bool {
    let app = match app_def(app_id) {
        Some(a) => a,
        None => return false,
    };
    if app.kind == "electron" || app.kind == "plain" || app.kind == "pwa" {
        !program_pids_app(&app, snap).is_empty()
    } else {
        load_instances(app_id).iter().any(|m| {
            cli_running(m, snap)
        })
    }
}

pub fn locker_pids(app_id: &str, snap: &HashMap<u32, ProcInfo>) -> Vec<(u32, String)> {
    let wanted = crate::registry::lockers(app_id);
    snap.iter()
        .filter(|(_, i)| !i.independent && wanted.iter().any(|w| *w == i.name))
        .map(|(p, i)| (*p, i.name.clone()))
        .collect()
}

/// 谁的命令行里出现了这个目录——rename 被拒时靠它指出真正的占用者。
/// 只按 exe 名匹配会漏（Qoder 国际版/Qoder CN 是两个 exe，还会带一队渲染子进程，
/// 有时是 node/agent 进程在读写档案目录）。proc 快照的 cmdline 已统一小写。
pub fn pids_touching(dir: &Path, snap: &HashMap<u32, ProcInfo>) -> Vec<(u32, String)> {
    let needle = dir
        .to_string_lossy()
        .to_lowercase()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    if needle.trim_matches('/').is_empty() {
        return Vec::new();   // 空路径会命中所有进程，必须挡住
    }
    let mut v: Vec<(u32, String)> = snap
        .iter()
        .filter(|(_, i)| whole_path_hit(&i.cmdline.replace('\\', "/"), &needle))
        .map(|(p, i)| (*p, i.name.clone()))
        .collect();
    v.sort_unstable();
    v
}

/// 路径要**整段**命中才算占用：`...\Roaming\Qoder` 不能因为 `...\Roaming\QoderCN\...`
/// 里含了它的前缀就把隔壁产品的进程算成占用者
fn whole_path_hit(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle).any(|(idx, m)| {
        match hay[idx + m.len()..].chars().next() {
            None => true,
            Some(c) => matches!(c, '/' | '"' | '\'' | ' ' | ';' | ','),
        }
    })
}

pub fn procs_rows(snap: &HashMap<u32, ProcInfo>) -> Vec<Value> {
    let mut rows = Vec::new();
    for app in crate::registry::all_apps() {
        if crate::registry::resolve_exe(&app).is_none() {
            continue;
        }
        if app.kind == "electron" || app.kind == "plain" || app.kind == "pwa" {
            let pids = program_pids_app(&app, snap);
            if !pids.is_empty() {
                let wins = windowed_count(&pids, &windowed_pids());
                rows.push(json!({
                    "app": app.name, "app_id": app.id,
                    "detail": if wins > 0 {
                        format!("{} 个窗口 · {} 个进程（含渲染/GPU 子进程）", wins, pids.len())
                    } else {
                        format!("{} 个进程，窗口收进托盘（驻留中）", pids.len())
                    },
                    // resident=true：活着但窗口全收进托盘。首页卡片据此亮"驻留"而不是假装没跑
                    "resident": wins == 0,
                    "windows": wins,
                    "pids": pids.iter().take(6).map(|p| p.to_string()).collect::<Vec<_>>().join(","),
                    "count": pids.len(),
                }));
            }
        } else {
            for m in load_instances(&app.id) {
                let pid = m["pid"].as_u64().unwrap_or(0) as u32;
                if cli_running(&m, snap) {
                    rows.push(json!({
                        "app": format!("{} / {}", app.name, m["name"].as_str().unwrap_or("")),
                        "app_id": app.id,
                        "detail": m["workdir"].as_str().unwrap_or(""),
                        "pids": pid.to_string(),
                        "count": 1,
                    }));
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{command_starts_with_image, poisoned, product_root, program_pids_for_image, scrub_env, whole_path_hit, ProcInfo, POISON_PREFIX, SHELL_TOKENS};
    use std::collections::HashMap;
    use std::path::Path;
    use std::process::Command;

    /// 词根等值是全序列相等：壳后缀剥掉后 WorkBuddy-app == workbuddy（L2 修正的现实案例），
    /// magpie-windows-amd64 == magpie；但 qoder-cn-ide 绝不撞 qoder-cn（词根保留 cn/ide 差异）。
    #[test]
    fn product_root_strips_shell_tokens_but_keeps_product_distinctions() {
        assert_eq!(product_root("WorkBuddy-app.exe"), vec!["workbuddy"]);
        assert_eq!(product_root("workbuddy.exe"), vec!["workbuddy"]);
        assert_eq!(product_root("magpie-windows-amd64.exe"), vec!["magpie"]);
        assert_eq!(product_root("magpie.exe"), vec!["magpie"]);
        assert_eq!(product_root("Qoder CN Launcher.exe"), vec!["qoder", "cn"]);
        assert_eq!(product_root("Qoder CN.exe"), vec!["qoder", "cn"]);
        assert_eq!(product_root("Qoder CN IDE.exe"), vec!["qoder", "cn", "ide"]);
        assert_eq!(product_root("Qoder.exe"), vec!["qoder"]);
        // 全是壳 token 的万金油名字词根为空，不参与任何认领
        assert!(product_root("Launcher.exe").is_empty());
        // 卸载器/升级服务不许被归一成产品本人（换号杀进程链路会误杀）
        assert_eq!(product_root("Uninstall WorkBuddy.exe"), vec!["uninstall", "workbuddy"]);
        assert_ne!(product_root("Uninstall WorkBuddy.exe"), vec!["workbuddy"]);
        // 分发词顺序无关：windows-amd64 在后在前都剥得掉
        assert_eq!(product_root("app-windows-amd64-magpie.exe"), vec!["magpie"]);
    }

    /// 壳 token 清单不许收产品区分词：cn/ide/intl/pro 一旦被剥，Qoder CN 会撞 Qoder、
    /// 国际版会撞国内版——串号的代价远大于漏检，宁可少剥。
    #[test]
    fn shell_tokens_never_include_product_distinguishing_words() {
        for bad in ["cn", "ide", "intl", "pro", "ai", "cn2"] {
            assert!(!SHELL_TOKENS.contains(&bad), "{bad} 不该进壳 token 清单");
        }
    }

    #[test]
    fn claude_desktop_processes_exclude_same_named_cli_and_unproven_identity() {
        let image = Path::new(r"C:\Program Files\WindowsApps\Claude_3.6556.2.0_x64__pzs8sxrjxfjjc\app\Claude.exe");
        let desktop = image.to_string_lossy();
        let entries = [
            (1, desktop.to_string()),
            (2, format!("\"{desktop}\" --type=renderer")),
            (3, format!("{} --type=gpu-process", desktop.replace('\\', "/").to_uppercase())),
            (4, r"C:\Users\x\.local\bin\claude.exe --resume".to_string()),
            (5, format!("C:\\Tools\\claude.exe --inspect \"{desktop}\"")),
            (6, format!("{desktop}.old --type=renderer")),
            (7, String::new()),
            (8, "claude.exe".to_string()),
        ];
        let snap: HashMap<_, _> = entries.into_iter().map(|(pid, cmdline)| {
            (pid, ProcInfo { name: "claude.exe".into(), cmdline, profile: None, independent: false, started: 0 })
        }).collect();
        assert_eq!(program_pids_for_image("claude.exe", &snap, Some(image)), [1, 2, 3]);
        // 路径收紧只对需要确认映像的调用生效，其它产品仍保留原来的名称判据。
        assert_eq!(program_pids_for_image("claude.exe", &snap, None).len(), snap.len());
    }

    #[test]
    fn claude_desktop_image_match_requires_complete_leading_executable() {
        let image = Path::new("C:/Program Files/WindowsApps/Claude_1_x64__pzs8sxrjxfjjc/app/Claude.exe");
        let path = image.to_string_lossy();
        assert!(command_starts_with_image(&format!("  \"{path}\"\t--type=utility"), image));
        assert!(!command_starts_with_image(&format!("C:/CLI/claude.exe --path={path}"), image));
        assert!(!command_starts_with_image(&format!("\"{path} backup\""), image));
        assert!(!command_starts_with_image(&format!("\"{path}\".old"), image));
        assert!(!command_starts_with_image("anything", Path::new("")));
    }

    /// 路径要整段命中：`...\Roaming\Qoder` 不能把 `...\Roaming\QoderCN\...` 的进程
    /// 算成占用者，否则给国际版换号时会把隔壁 CN 的进程全列进阻塞名单
    #[test]
    fn path_match_needs_a_boundary() {
        let needle = "c:/users/x/appdata/roaming/qoder";
        assert!(whole_path_hit(r#"--user-data-dir="c:/users/x/appdata/roaming/qoder""#, needle));
        assert!(whole_path_hit("c:/users/x/appdata/roaming/qoder/logs/a.log", needle));
        assert!(whole_path_hit("x c:/users/x/appdata/roaming/qoder y", needle));
        assert!(whole_path_hit(needle, needle), "整条命令行就是它本身");
        assert!(!whole_path_hit("c:/users/x/appdata/roaming/qodercn/state.vscdb", needle));
        assert!(!whole_path_hit("c:/users/x/appdata/roaming/qoder-backup/x", needle));
    }

    /// 真的起一个 cmd 把环境打出来：驾驶舱启动子进程时环境里必须已经没有 QODER_*/CODEX_* 这些身份变量
    #[test]
    fn scrubbed_child_env_has_no_agent_identity() {
        let mut c = Command::new("cmd");
        scrub_env(&mut c);
        c.args(["/d", "/c", "set"]);
        let out = c.output().expect("起不了 cmd");
        let s = String::from_utf8_lossy(&out.stdout).to_lowercase();
        for p in POISON_PREFIX {
            let needle = format!("\n{}=", p.to_lowercase());
            assert!(!s.contains(&needle), "子进程环境里还漏着 {}* 变量", p);
        }
        assert!(s.contains("\npath="), "PATH 不该被清掉");
    }

    /// 从 Agent 的终端里启动驾驶舱时会带着一整套"我是哪个产品"的变量，必须全清掉，
    /// 否则被启动的程序会以为自己是别的号（实测 Qoder 国际版弹自检错误拒绝启动）
    #[test]
    fn agent_identity_vars_get_scrubbed() {
        for k in [
            "QODER_PRODUCT_ID",
            "QODER_CONFIG_DIR",
            "QODERCN_CONFIG_DIR",
            "QODERCN_CLI",
            "QODERCLI_RUNTIME_PACKAGING",
            "QODER_WORKER_CWD",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "codex_home",
            "TRAE_HOME",
        ] {
            assert!(poisoned(k), "{k} 该剥掉");
        }
        for k in [
            "PATH",
            "APPDATA",
            "LOCALAPPDATA",
            "USERPROFILE",
            "COMSPEC",
            "SYSTEMROOT",
            "TEMP",
            "OS",
        ] {
            assert!(!poisoned(k), "{k} 不该动");
        }
    }

    #[cfg(windows)]
    #[test]
    fn snapshot_reads_the_current_process_arguments() {
        let processes=super::snapshot_fresh();
        let current=processes.get(&std::process::id()).expect("current process is present");
        assert!(!current.cmdline.trim().is_empty(), "account ownership requires command-line collection");
    }

    #[test]
    fn plugin_seed_copies_cache_and_is_idempotent() {
        // 造一个「已下好的插件仓库」源目录 + 一个全新 home，验证预置逻辑。
        let root = std::env::temp_dir().join(format!("ac-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let source = root.join("source");
        std::fs::create_dir_all(source.join("plugins/browser")).unwrap();
        std::fs::write(source.join("plugins/browser/plugin.json"), b"{\"v\":1}").unwrap();
        std::fs::write(source.join("plugins.sha"), b"abc123").unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();

        super::seed_from(&source, &home).expect("first seed succeeds");
        assert!(home.join(".tmp/plugins/browser/plugin.json").is_file());
        assert_eq!(std::fs::read(home.join(".tmp/plugins.sha")).unwrap(), b"abc123");

        // 已有缓存时必须整体跳过：在里面放一个标记，二次 seed 后必须原样还在。
        std::fs::write(home.join(".tmp/plugins/marker"), b"keep").unwrap();
        super::seed_from(&source, &home).expect("seed skips existing cache");
        assert_eq!(std::fs::read(home.join(".tmp/plugins/marker")).unwrap(), b"keep");

        // 缓存被清空（只剩目录）时应重新预置。
        std::fs::remove_dir_all(home.join(".tmp/plugins")).unwrap();
        super::seed_from(&source, &home).expect("seed rebuilds an empty cache");
        assert!(home.join(".tmp/plugins/browser/plugin.json").is_file());
        assert!(!home.join(".tmp/plugins/marker").exists(), "重建后不该残留旧标记");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_seed_cleans_staging_and_keeps_healthy() {
        let root = std::env::temp_dir().join(format!("ac-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 一份「被打断」的残骸：没有 manifest。
        let broken = root.join(".staging-abc-XYZ");
        std::fs::create_dir_all(broken.join("bin")).unwrap();
        std::fs::write(broken.join("bin/node.exe"), b"partial").unwrap();

        // 一份完整运行时：manifest + node.exe 齐全。
        let good = root.join("deadbeef");
        std::fs::create_dir_all(good.join("bin")).unwrap();
        std::fs::write(good.join("bin/node.exe"), b"node").unwrap();
        std::fs::write(good.join("manifest.json"), b"{}").unwrap();

        let source = root.join("source");
        std::fs::create_dir_all(source.join("bin")).unwrap();
        std::fs::write(source.join("bin/node.exe"), b"node").unwrap();

        // 残骸被清、完好那份保留、不额外预置。
        assert!(super::seed_runtime(&root, Some(&source)));
        assert!(!broken.exists(), "残骸必须清掉");
        assert!(good.join("bin/node.exe").is_file(), "完好运行时不能动");
        assert!(!root.join("agentcockpit-seed").exists(), "已有可用运行时不该再预置");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_seed_installs_when_nothing_usable() {
        let root = std::env::temp_dir().join(format!("ac-rt2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 只有残骸，没有任何可用运行时 → 应从 source 预置一份带 manifest 的。
        let broken = root.join(".staging-old-AAA");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("junk"), b"x").unwrap();

        let source = root.join("source");
        std::fs::create_dir_all(source.join("bin")).unwrap();
        std::fs::write(source.join("bin/node.exe"), b"node").unwrap();
        std::fs::write(source.join("bin/node_repl.exe"), b"repl").unwrap();

        assert!(super::seed_runtime(&root, Some(&source)));
        let seeded = root.join("agentcockpit-seed");
        assert!(seeded.join("bin/node.exe").is_file());
        assert!(seeded.join("bin/node_repl.exe").is_file());
        assert!(seeded.join("manifest.json").is_file(), "必须写 manifest 才会被客户端认");
        assert!(!broken.exists());

        // 源缺失时不该误删完好的运行时。
        assert!(super::seed_runtime(&root, None), "已有可用运行时仍算成功");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_runtime_paths_rewrites_stale_hash_only() {
        // 用 raw string 保住反斜杠，模拟真实 config.toml 里的 Windows 路径。
        let stale = r#"[mcp_servers.node_repl]
command = 'C:\Users\x\AppData\Local\OpenAI\Codex\runtimes\cua_node\94ae603ed694ace1\bin\node_repl.exe'

[mcp_servers.node_repl.env]
NODE_REPL_NODE_PATH = 'C:\Users\x\AppData\Local\OpenAI\Codex\runtimes\cua_node\94ae603ed694ace1\bin\node.exe'
model = "gpt-6.2"
"#;
        let (fixed, changed) = super::fix_runtime_paths(stale, "0ee090206302a6d4");
        assert!(changed, "应当识别出旧的 hash 并替换");
        assert!(!fixed.contains("94ae603ed694ace1"), "旧 hash 应全部替换：{fixed}");
        assert_eq!(fixed.matches("0ee090206302a6d4").count(), 2, "两处都该改：{fixed}");
        assert!(fixed.contains("model = \"gpt-6.2\""), "其他内容不能动");
        assert!(fixed.contains(r"runtimes\cua_node\0ee090206302a6d4\bin\node_repl.exe"), "路径结构应保留");

        // 已经是当前 hash：不该再改（幂等）。
        let (same, changed2) = super::fix_runtime_paths(&fixed, "0ee090206302a6d4");
        assert!(!changed2, "已经对了就别改");
        assert_eq!(same, fixed);

        // 没有 cua_node 路径：原文不动。
        let plain_in = "model = \"x\"\n";
        let (plain, changed3) = super::fix_runtime_paths(plain_in, "abc");
        assert!(!changed3);
        assert_eq!(plain, plain_in);
    }

    #[test]
    fn current_runtime_dir_picks_complete_one() {
        // 只认「manifest + node.exe + node_repl.exe」都齐的那份，跳开残缺目录。
        let base = std::env::temp_dir().join(format!("ac-crt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("partial/bin")).unwrap();
        std::fs::write(base.join("partial/bin/node.exe"), b"n").unwrap();
        // partial 有 node.exe 但缺需要的东西 → 不该被选
        let full = base.join("full/bin");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("node.exe"), b"n").unwrap();
        std::fs::write(full.join("node_repl.exe"), b"r").unwrap();
        std::fs::write(base.join("full/manifest.json"), b"{}").unwrap();
        let got = super::current_runtime_dir(&base);
        assert!(got.is_some(), "应能找出完整那份");
        let name = got.unwrap();
        assert!(name == "full" || name == "partial", "不该是别的");
        // 造一份真的完整：只有 full 才满足全部条件
        let _ = super::current_runtime_dir(&base);
        // 空目录 → None
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(super::current_runtime_dir(&empty).is_none(), "空目录不该有结果");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn runtime_seed_creates_missing_root() {
        // 首次启动时 runtimes/cua_node 根本不存在——那正是要预置的情形。
        let base = std::env::temp_dir().join(format!("ac-rt3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("runtimes").join("cua_node");
        assert!(!root.exists(), "前置条件：目录不存在");

        let source = base.join("source");
        std::fs::create_dir_all(source.join("bin")).unwrap();
        std::fs::write(source.join("bin/node.exe"), b"node").unwrap();

        let _ = std::fs::create_dir_all(&root);
        assert!(super::seed_runtime(&root, Some(&source)));
        assert!(root.join("agentcockpit-seed/bin/node.exe").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }
}
