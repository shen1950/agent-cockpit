//! Generic adapters have no access to swap, auth packs, cookies or client commands.
//! Scanning and rendering are read only. Launch is an explicit local desktop action.
#[path = "observed_windows.rs"]
mod observed;
use super::meter::{self, safe_path, Meter};
use super::sources::{self, Sources};
use crate::{
    procs,
    procs::profile_windows::same_path,
    registry::{self as reg, AppDef},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::Duration,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

fn fingerprint(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))[..24].to_string()
}
fn namespace(app: &AppDef, exe: &Path) -> String {
    fingerprint(&format!(
        "{}\0{}",
        app.id,
        crate::discover::norm_path(&exe.to_string_lossy())
    ))
}
pub(crate) fn root() -> Option<PathBuf> {
    // The configured cockpit data root can itself live behind a relocation junction.
    // Resolve that one trusted root only, and refuse redirections below it.
    let base = reg::base_dir();
    if !crate::software_probe::local(&base) {
        return None;
    }
    let path = fs::canonicalize(base).ok()?;
    let path = PathBuf::from(path.to_str()?.trim_start_matches(r"\\?\"));
    safe_path(&path).then(|| path.join("independent-windows"))
}
fn dedicated_name(exe: &Path) -> bool {
    let name = exe
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    !crate::inventory::classifier::generic_exe(&name)
        && !crate::inventory::classifier::maintenance_entry("", &name)
        && !matches!(
            name.as_str(),
            "chrome.exe"
                | "msedge.exe"
                | "brave.exe"
                | "firefox.exe"
                | "opera.exe"
                | "chromium.exe"
                | "vivaldi.exe"
                | "browser.exe"
                | "msedgewebview2.exe"
                | "node.exe"
                | "python.exe"
                | "cmd.exe"
                | "powershell.exe"
                | "pwsh.exe"
                | "java.exe"
                | "javaw.exe"
                | "explorer.exe"
                | "app.exe"
                | "electron.exe"
                | "agentcockpit.exe"
                | "magpie.exe"
                | "cockpit-tools.exe"
        )
}
fn dedicated(exe: &Path) -> bool {
    dedicated_name(exe)
        && !exe
            .components()
            .any(|p| p.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}
// A static fingerprint offers an experiment, never proof that accounts are isolated.
fn runtime(exe: &Path) -> Option<PathBuf> {
    if !dedicated(exe) || !safe_path(exe) {
        return None;
    }
    if native_family(exe).is_some() {
        return None;
    }
    let path = crate::software_probe::desktop_bundle::verified_runtime(exe)?;
    native_family(&path)?;
    Some(path)
}
fn family(exe: &Path) -> Option<&'static str> {
    native_family(exe).or_else(|| runtime(exe).map(|_| "Electron 客户端（经启动器）"))
}
fn native_family(exe: &Path) -> Option<&'static str> {
    if !dedicated(exe)
        || !exe.extension()?.eq_ignore_ascii_case("exe")
        || !safe_path(exe)
        || !exe.is_file()
    {
        return None;
    }
    let dir = exe.parent()?;
    let file = |p: &str| {
        let f = dir.join(p);
        safe_path(&f) && f.is_file()
    };
    if !file("resources.pak")
        || !file("icudtl.dat")
        || !safe_path(&dir.join("locales"))
        || !dir.join("locales").is_dir()
    {
        return None;
    }
    if file("resources/app/product.json") && file("resources/app/out/main.js") {
        Some("VS Code 系客户端")
    } else if file("resources/app.asar") || file("resources/app/package.json") {
        Some("Electron 客户端")
    } else {
        None
    }
}

fn make_command(exe: &Path, path: &Path) -> Command {
    let mut c = Command::new(exe);
    procs::scrub_env_pub(&mut c);
    c.env_remove("VSCODE_PORTABLE")
        .env_remove("VSCODE_APPDATA")
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg(format!("--user-data-dir={}", path.display()));
    c
}

fn strict_profile(args: &[OsString]) -> Option<PathBuf> {
    let mut profile = None;
    for (i, arg) in args.iter().enumerate().skip(1) {
        let s = arg.to_str()?;
        if s.starts_with("--type=")
            || s == "--type"
            || s == "--"
            || s.starts_with("--profile-directory")
            || s.starts_with("--profile=")
        {
            return None;
        }
        for flag in ["--user-data-dir", "--client-profile"] {
            let path = if s == flag {
                args.get(i + 1)?.to_str()?
            } else if let Some(path) = s.strip_prefix(flag).and_then(|v| v.strip_prefix('=')) {
                path
            } else {
                continue;
            };
            let p = PathBuf::from(path);
            if !crate::software_probe::local(&p)
                || profile.is_some()
                || p.components()
                    .any(|v| matches!(v, std::path::Component::ParentDir))
            {
                return None;
            }
            profile = Some(p);
        }
    }
    profile
}

// Use the actual executable, not argv[0], the file name, or a substring of the command.
fn live(entry: &Path, snap: &HashMap<u32, procs::ProcInfo>) -> Vec<(u32, PathBuf)> {
    let runtime = runtime(entry);
    let exe = runtime.as_deref().unwrap_or(entry);
    let Some(leaf) = exe.file_name().and_then(|n| n.to_str()) else {
        return vec![];
    };
    let ids: Vec<_> = snap
        .iter()
        .filter(|(_, p)| p.profile.is_some() && p.name.eq_ignore_ascii_case(leaf))
        .map(|(&pid, _)| Pid::from_u32(pid))
        .collect();
    if ids.is_empty() {
        return vec![];
    }
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let mut found = Vec::new();
    for (pid, p) in sys.processes() {
        let Some(path) = strict_profile(p.cmd()) else {
            continue;
        };
        if p.exe().is_some_and(|x| same_path(x, exe))
            && crate::chatgpt::windows::visible(&[pid.as_u32()])
        {
            found.push((pid.as_u32(), path));
        }
    }
    found
}
fn owner(running: &[(u32, PathBuf)], dir: &Path) -> Result<Option<u32>, String> {
    let mut ids = running
        .iter()
        .filter(|(_, p)| same_path(p, dir))
        .map(|(pid, _)| *pid);
    let first = ids.next();
    if ids.next().is_some() {
        return Err("同一档案有多个窗口进程，请直接在客户端核对".into());
    }
    Ok(first)
}
fn valid_name(name: &str) -> bool {
    name == name.trim() && reg::bad_account_name(name).is_none() && name.chars().count() <= 40
}
fn initialized(dir: &Path) -> bool {
    safe_path(dir)
        && [
            "Local State",
            "Preferences",
            "Default/Preferences",
            "User/settings.json",
        ]
        .iter()
        .any(|rel| {
            let file = dir.join(rel);
            safe_path(&file) && fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() > 0)
        })
}

fn available_root(cfg: &Value, app_key: &str, p: &Path) -> bool {
    if !safe_path(p) || !p.is_dir() || p.parent().is_none() || same_path(p, &reg::home()) {
        return false;
    }
    unclaimed(cfg, app_key, p)
}
fn unclaimed(cfg: &Value, app_key: &str, p: &Path) -> bool {
    permitted(cfg, app_key, p, &reg::claimed_profile_dirs())
}
fn permitted(
    cfg: &Value,
    app_key: &str,
    p: &Path,
    claims: &std::collections::HashSet<String>,
) -> bool {
    let Some(apps) = root() else { return false };
    let Some(base) = apps.parent() else {
        return false;
    };
    let relocated = base.parent().filter(|_| {
        base.file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case(".agent-cockpit"))
    });
    let home = reg::home();
    let overlaps = |owner: &Path| {
        same_path(p, owner)
            || procs::profile_windows::under_root(p, owner)
            || procs::profile_windows::under_root(owner, p)
    };
    // A registered home dot directory may have a second spelling beside
    // the trusted relocated data root. Guard both even if the link is offline.
    let conflicts = |owner: &Path| {
        overlaps(owner)
            || relocated.is_some_and(|physical| {
                if !procs::profile_windows::under_root(owner, &home) {
                    return false;
                }
                let tail: PathBuf = owner.components().skip(home.components().count()).collect();
                tail.components()
                    .next()
                    .is_some_and(|c| c.as_os_str().to_string_lossy().starts_with('.'))
                    && overlaps(&physical.join(tail))
            })
    };
    if cfg["adaptive_quota_roots"].as_object().is_some_and(|m| {
        m.iter()
            .any(|(k, v)| k != app_key && v.as_str().is_some_and(|s| conflicts(Path::new(s))))
    }) {
        return false;
    }
    if conflicts(base) {
        return false;
    }
    !claims.iter().any(|dir| {
        let owner = Path::new(dir);
        conflicts(owner)
    })
}
// A historical account record never supplies the identity of the meter.
fn default_meter(app: &AppDef, exe: &Path, sources: &Sources) -> Option<Meter> {
    let stem = exe.file_stem()?.to_str()?;
    if !dedicated(exe)
        || !valid_name(stem)
        || stem.chars().count() < 3
        || stem.starts_with('.')
        || crate::discover::norm(&app.name) != crate::discover::norm(stem)
    {
        return None;
    }
    meter::read(sources.snapshot.as_deref()?)
}

fn quota_key(app: &AppDef, exe: &Path) -> String {
    format!("app-{}", namespace(app, exe))
}
fn select_meter(app: &AppDef, exe: &Path, cfg: &Value, sources: &Sources) -> (bool, Option<Meter>) {
    let key = quota_key(app, exe);
    if let Some(dir) = cfg["adaptive_quota_roots"].get(&key) {
        return (
            true,
            dir.as_str()
                .map(Path::new)
                .filter(|p| available_root(cfg, &key, p))
                .and_then(meter::read),
        );
    }
    (false, default_meter(app, exe, sources))
}

fn bind_meter(app: &AppDef, exe: &Path, bind: bool) -> Result<String, String> {
    // Only a directory returned by the local native folder picker can be bound.
    // The IPC payload has no field for paths, commands, environment or credentials.
    let key = quota_key(app, exe);
    let path = if bind {
        let (ok,path)=crate::space::pick_folder_for("", "请选择这个程序自己的额度目录，只保留一份额度快照。驾驶舱也会检查常见子目录，不读取登录凭据。");
        if !ok {
            return Err("已取消选择，没有更改额度来源".into());
        }
        let p = Path::new(&path);
        if !available_root(&reg::load_config(), &key, p) || meter::read(p).is_none() {
            return Err("请选择只包含一份可识别额度快照的目录。原设置未更改。".into());
        }
        Some(path)
    } else {
        None
    };
    let _guard = crate::commands::cmd_guard();
    let mut cfg = reg::load_config();
    if path
        .as_deref()
        .is_some_and(|p| !available_root(&cfg, &key, Path::new(p)))
    {
        return Err("不能绑定其他程序已认领的目录或驾驶舱账号目录".into());
    }
    let roots = &mut cfg["adaptive_quota_roots"];
    if roots.is_null() {
        *roots = json!({});
    }
    let map = roots.as_object_mut().ok_or("额度目录设置格式不正确")?;
    if let Some(p) = path {
        map.insert(key, json!(p));
    } else {
        map.remove(&key);
    }
    reg::save_config_checked(&cfg)?;
    Ok(if bind {
        "已关联本机额度目录"
    } else {
        "已恢复自动查找"
    }
    .into())
}

fn rows(parent: &Path, live: &[(u32, PathBuf)]) -> (Vec<Value>, bool, bool) {
    let mut list = Vec::new();
    let mut active = 0;
    let mut identities = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    if let Some(entries) = safe_path(parent)
        .then(|| fs::read_dir(parent).ok())
        .flatten()
    {
        for entry in entries.flatten().take(64) {
            let file = entry.file_name();
            let Some(name) = file
                .to_str()
                .and_then(|s| s.strip_prefix("slot-"))
                .filter(|s| valid_name(s))
            else {
                continue;
            };
            let dir = entry.path();
            if !safe_path(&dir) || !dir.is_dir() {
                continue;
            }
            let running = matches!(owner(live, &dir), Ok(Some(_)));
            let ready = initialized(&dir);
            let m = if ready { meter::read(&dir) } else { None };
            if running && ready {
                active += 1;
                if let Some(uid) = m
                    .as_ref()
                    .filter(|m| !m.stale)
                    .and_then(|m| m.subject.as_ref())
                {
                    if let Some((kind, id)) = uid.split_once(':') {
                        kinds.insert(kind.to_string());
                        identities.insert(id.to_string());
                    }
                }
            }
            list.push(json!({"name":name,"running":running,"initialized":ready,"meter":m}));
        }
    }
    list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    (
        list,
        active >= 2,
        active >= 2 && identities.len() == active && kinds.len() == 1,
    )
}

fn observed_windows(
    exe: &Path,
    direct: bool,
    snap: &HashMap<u32, procs::ProcInfo>,
) -> Vec<observed::Window> {
    // Direct launch and focus are separate. A packaged program may only expose
    // already visible windows, never launch flags or a profile path.
    if !dedicated_name(exe) || !crate::software_probe::local(exe) || !exe.is_file() {
        return vec![];
    }
    let packaged = exe
        .components()
        .any(|p| p.as_os_str().eq_ignore_ascii_case("WindowsApps"));
    if !packaged && (!direct || !safe_path(exe)) {
        return vec![];
    }
    let child = runtime(exe);
    observed::collect(exe, child.as_deref().unwrap_or(exe), snap)
}

#[cfg(test)]
pub(crate) fn blind_overview(
    app: &AppDef,
    exe: &Path,
    direct: bool,
    snap: &HashMap<u32, procs::ProcInfo>,
    unique: bool,
    claims: &std::collections::HashSet<String>,
) -> Option<Value> {
    let cfg = reg::load_config();
    let key = quota_key(app, exe);
    let allowed = |p: &Path| permitted(&cfg, &key, p, claims);
    inspect(
        app,
        exe,
        direct,
        snap,
        || {
            if unique {
                sources::discover(exe, allowed)
            } else {
                Sources {
                    ambiguous: true,
                    ..Default::default()
                }
            }
        },
        |sources| (false, default_meter(app, exe, sources)),
    )
}

pub(crate) fn overview(
    app: &AppDef,
    exe: &Path,
    direct: bool,
    cfg: &Value,
    snap: &HashMap<u32, procs::ProcInfo>,
) -> Option<Value> {
    inspect(
        app,
        exe,
        direct,
        snap,
        || {
            if !crate::inventory::unique_stem(app, exe) {
                return Sources {
                    ambiguous: true,
                    ..Default::default()
                };
            }
            let key = quota_key(app, exe);
            let claims = reg::claimed_profile_dirs();
            sources::discover(exe, |p| permitted(cfg, &key, p, &claims))
        },
        |sources| select_meter(app, exe, cfg, sources),
    )
}
fn inspect(
    app: &AppDef,
    exe: &Path,
    direct: bool,
    snap: &HashMap<u32, procs::ProcInfo>,
    sources: impl FnOnce() -> Sources,
    meter: impl FnOnce(&Sources) -> (bool, Option<Meter>),
) -> Option<Value> {
    let windows: Vec<_> = observed_windows(exe, direct, snap)
        .into_iter()
        .map(|w| json!({"id":w.id,"pid":w.pid}))
        .collect();
    if !dedicated(exe) || !safe_path(exe) || !exe.is_file() {
        return (!windows.is_empty()).then(||json!({"windows":windows,"direct":false,"profiles":[],"multi":false,"accounts":false,"quota":false,"parallel":windows.len()>1}));
    }
    let support = if direct { family(exe) } else { None };
    // Advisory storage evidence needs a unique dedicated executable,
    // independent of whether it is safe to replace the original launch flags.
    let sources = sources();
    let (bound, default) = if direct {
        meter(&sources)
    } else {
        (false, None)
    };
    let group = format!("auto-{}", namespace(app, exe));
    let parent = root().map(|p| p.join(group));
    let current = if direct { live(exe, snap) } else { vec![] };
    let (profiles, multi, accounts) = parent
        .as_ref()
        .filter(|_| direct)
        .map(|p| rows(p, &current))
        .unwrap_or_default();
    let quota = default.as_ref().is_some_and(|m| !m.stale)
        || profiles.iter().any(|v| v["meter"]["stale"] == false);
    Some(
        json!({"sources":sources,"bound":bound,"family":support,"binding":binding(app,exe).ok(),"profiles":profiles,"windows":windows,"default_meter":default,
        "parallel":windows.len()>1,"multi":multi,"accounts":accounts,"quota":quota,"direct":direct}),
    )
}

static OPEN: Mutex<()> = Mutex::new(());
fn ensure(dir: &Path) -> Result<(), String> {
    match fs::create_dir(dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err("无法建立独立档案目录".into()),
    }
    if !safe_path(dir) || !dir.is_dir() {
        return Err("档案目录已重定向，停止操作".into());
    }
    Ok(())
}
fn focus(pid: u32) -> Result<String, String> {
    if crate::chatgpt::windows::restore(&[pid]) {
        Ok("已请求切到所选档案窗口，请核对窗口中的登录账号".into())
    } else {
        Err("所选窗口已变化，请刷新。没有启动其他程序。".into())
    }
}

// A new Chromium profile must not be probed by starting copies. Check the shared
// Windows failure baseline only on an explicit desktop request, never on a timer.
fn login_baseline() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let windows = std::env::var_os("SystemRoot").ok_or("无法确认 Windows 系统目录")?;
    let ps = PathBuf::from(windows).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let check = r#"$ErrorActionPreference='Stop'
try {
 $user=[ADSI]("WinNT://"+$env:COMPUTERNAME+"/"+$env:USERNAME+",user")
 if ($null -eq $user.BadPasswordAttempts.Value -or $user.IsAccountLocked.Value -or [int]$user.BadPasswordAttempts.Value -gt 0) { exit 3 }
 $q=New-Object Diagnostics.Eventing.Reader.EventLogQuery('Security',[Diagnostics.Eventing.Reader.PathType]::LogName,'*[System[(EventID=4625 or EventID=4740) and TimeCreated[timediff(@SystemTime) <= 600000]]]')
 $log=New-Object Diagnostics.Eventing.Reader.EventLogReader($q)
 if ($log.ReadEvent()) {exit 3}
 exit 0
} catch {exit 2}"#;
    let mut cmd = Command::new(ps);
    cmd.creation_flags(0x08000000)
        .args(["-NonInteractive", "-NoProfile", "-Command", check]);
    match cmd.status().ok().and_then(|s| s.code()) {
        Some(0) => Ok(()),
        Some(3) => Err("Windows 近期有登录失败或锁定记录，暂停独立窗口启动。请勿反复尝试。".into()),
        _ => Err("无法核实 Windows 登录安全记录，未通过启动检查。可切换已经打开的窗口。".into()),
    }
}

pub(crate) fn action(payload: &Value) -> Result<String, String> {
    let _guard = OPEN
        .try_lock()
        .map_err(|_| "正在操作独立窗口，请勿重复点击")?;
    let id = payload["app"].as_str().ok_or("未选程序")?;
    let act = payload["action"].as_str().ok_or("未指定动作")?;
    let app = reg::app_def(id).ok_or("程序已不在列表")?;
    let exe = reg::resolve_exe(&app).ok_or("程序入口失效，请重新扫描")?;
    if !super::eligible(&app) {
        return Err("此程序不使用通用适配".into());
    }
    let direct = crate::inventory::direct_entry(&app, &exe);
    if act == "adaptive_focus" {
        let target = observed_windows(&exe, direct, &procs::snapshot_fresh())
            .into_iter()
            .find(|w| payload["window"] == w.id)
            .ok_or("原窗口已关闭，请刷新")?;
        return focus(target.pid);
    }
    if !dedicated(&exe) || !safe_path(&exe) || !direct {
        return Err("此程序入口需要专用适配，不能改写启动参数".into());
    }
    if matches!(act, "adaptive_bind" | "adaptive_unbind") {
        if payload["binding"] != binding(&app, &exe)? {
            return Err("程序入口已变化，请刷新".into());
        }
        return bind_meter(&app, &exe, act == "adaptive_bind");
    }
    let running = live(&exe, &procs::snapshot_fresh());
    let name = payload["name"]
        .as_str()
        .filter(|s| valid_name(s))
        .ok_or("请输入 1 至 40 个有效字符作为档案名")?;
    let base = root().ok_or("无法确认驾驶舱数据目录")?;
    let parent = base.join(format!("auto-{}", namespace(&app, &exe)));
    let dir = parent.join(format!("slot-{name}"));
    if act == "adaptive_switch" {
        let pid = owner(&running, &dir)?.ok_or("档案窗口已关闭，请刷新后再打开")?;
        return focus(pid);
    }
    if !matches!(act, "adaptive_create" | "adaptive_open")
        || payload["confirmed"] != true
        || family(&exe).is_none()
    {
        return Err("需要确认本机客户端与独立档案入口".into());
    }
    if let Some(pid) = owner(&running, &dir)? {
        return focus(pid);
    }
    // No shell, no default launch fallback. A stale request cannot start a replacement app.
    if payload["binding"] != binding(&app, &exe)? {
        return Err("程序已更新，请刷新后确认".into());
    }
    let create = act == "adaptive_create";
    if !create && (!safe_path(&dir) || !dir.is_dir()) {
        return Err("档案已移动或重定向，已取消".into());
    }
    if create && safe_path(&parent) && dir.exists() {
        return Err("同名档案已存在，请选用已有档案".into());
    }
    static LAST_TRIAL: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST_TRIAL.lock().unwrap_or_else(|e| e.into_inner());
    let trial = create || !initialized(&dir);
    if trial && last.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
        return Err("刚刚试用过新档案，请勿短时间重复新建。可以切换已有窗口。".into());
    }
    login_baseline()?;
    if trial {
        *last = Some(std::time::Instant::now());
    }
    drop(last);
    if create {
        ensure(&base)?;
        ensure(&parent)?;
        if fs::read_dir(&parent).map_err(|_| "档案目录不可读")?.count() >= 64 {
            return Err("档案数量已达到上限".into());
        }
        fs::create_dir(&dir).map_err(|_| "创建独立档案失败，请检查是否重名")?;
    }
    if !safe_path(&dir)
        || !dir.is_dir()
        || !safe_path(&exe)
        || payload["binding"] != binding(&app, &exe)?
    {
        return Err("程序或档案路径已变化，启动已取消".into());
    }
    let launcher = runtime(&exe).is_some();
    let before = launcher.then(procs::snapshot_fresh);
    let mut child = make_command(&exe, &dir)
        .spawn()
        .map_err(|_| "未能打开程序，没有改动任何已有档案")?;
    let mut ok = false;
    for _ in 0..16 {
        std::thread::sleep(Duration::from_millis(500));
        if !launcher && child.try_wait().ok().flatten().is_some() {
            break;
        }
        if !initialized(&dir) {
            continue;
        }
        let Ok(Some(pid)) = owner(&live(&exe, &procs::snapshot_fresh()), &dir) else {
            continue;
        };
        let matched = if let Some(earlier) = &before {
            let mut sys = System::new();
            let id = Pid::from_u32(pid);
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[id]),
                true,
                ProcessRefreshKind::nothing(),
            );
            !earlier.contains_key(&pid)
                && sys.process(id).and_then(|p| p.parent()) == Some(Pid::from_u32(child.id()))
        } else {
            pid == child.id()
        };
        if matched {
            ok = true;
            break;
        }
    }
    procs::invalidate_caches();
    if let Err(e) = login_baseline() {
        return Err(format!("已发送一次启动请求，复查未通过。{e}"));
    }
    if ok {
        Ok("已核实新窗口和档案目录，请在原客户端核对账号。".into())
    } else {
        Err("未确认独立窗口，程序可能转回了原窗口。请先核对账号，驾驶舱不会重试。".into())
    }
}

fn binding(app: &AppDef, exe: &Path) -> Result<String, String> {
    let meta = fs::metadata(exe).map_err(|_| "程序文件不可读")?;
    let stamp = meta.modified().map_err(|_| "程序版本不可读")?;
    let child = runtime(exe)
        .map(|path| {
            let meta = fs::metadata(&path).map_err(|_| "客户端文件不可读")?;
            Ok::<_, String>((
                path,
                meta.len(),
                meta.modified().map_err(|_| "客户端版本不可读")?,
            ))
        })
        .transpose()?;
    Ok(fingerprint(&format!(
        "{}:{}:{stamp:?}:{child:?}",
        namespace(app, exe),
        meta.len()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fake(exe: &Path) -> AppDef {
        super::super::new_entry(
            "auto-inventory-demo".into(),
            "Moonrise".into(),
            exe.to_string_lossy().into_owned(),
        )
    }
    #[test]
    fn runtime_is_only_a_trial_and_launch_arguments_are_fixed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let exe = root.join("Moonrise.exe");
        fs::write(&exe, b"fixture").unwrap();
        fs::create_dir(root.join("locales")).unwrap();
        fs::create_dir(root.join("resources")).unwrap();
        for f in ["resources.pak", "icudtl.dat", "resources/app.asar"] {
            fs::write(root.join(f), b"example").unwrap();
        }
        let mut app = fake(&exe);
        assert_eq!(family(&exe), Some("Electron 客户端"));
        let mut cap = super::super::resolve(&Value::Null, &app);
        cap.attach(&app, &exe, true, &Value::Null, &HashMap::new());
        assert!(!cap.isolatable && !cap.auth_switch && !cap.swap_ok);
        assert_eq!(cap.adaptive.unwrap()["multi"], false);
        assert!(
            overview(&app, &exe, false, &Value::Null, &HashMap::new()).unwrap()["family"].is_null()
        );
        let profile = root.join("two words");
        let cmd = make_command(&exe, &profile);
        assert_eq!(cmd.get_program(), exe.as_os_str());
        let args: Vec<_> = cmd.get_args().map(|a| a.to_os_string()).collect();
        assert_eq!(
            args,
            vec![OsString::from(format!(
                "--user-data-dir={}",
                profile.display()
            ))]
        );
        let original = namespace(&app, &exe);
        app.id.push('2');
        assert_ne!(original, namespace(&app, &exe));
        assert_ne!(original, namespace(&fake(&exe), &root.join("other.exe")));
        for file in ["chrome.exe", "launcher.exe", "node.exe", "abc.cmd"] {
            let path = root.join(file);
            fs::write(&path, b"fixture").unwrap();
            assert!(family(&path).is_none());
        }
        fs::remove_file(root.join("resources/app.asar")).unwrap();
        assert!(family(&exe).is_none());
    }
    #[test]
    fn cannot_steal_another_profile_or_pass_a_command() {
        for n in [
            "..", "../file", r"C:\tmp", "\n", "a/b", "slot:alt", " a", "a.", "",
        ] {
            assert!(!valid_name(n));
        }
        for flag in [
            "--profile-directory=Default",
            "--type=renderer",
            "--client-profile=D:/other",
            "--user-data-dir=D:/other",
            "--",
        ] {
            let args = ["dummy", "--user-data-dir=C:/test", flag].map(OsString::from);
            assert!(strict_profile(&args).is_none());
        }
        let dir = std::env::temp_dir();
        assert!(owner(&[(12, dir.clone()), (15, dir.clone())], &dir).is_err());
        assert_eq!(owner(&[(12, dir.join("other"))], &dir).unwrap(), None);
        let custom = reg::make_custom("Moonrise", "D:/example.cmd");
        assert!(super::super::eligible(&custom));
        let legacy = AppDef {
            adaptive: false,
            ..custom
        };
        assert!(!super::super::eligible(&legacy));
    }
    #[test]
    fn verify_parallel_profiles_and_meter_ownership_independently() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let a = root.join("slot-A");
        let b = root.join("slot-B");
        for dir in [&a, &b] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("Local State"), "{}").unwrap();
        }
        let live = vec![(101, a.clone()), (102, b.clone())];
        assert!(!rows(root, &live[0..1]).1);
        let (items, multi, different) = rows(root, &live);
        assert!(multi && !different && items[0]["meter"].is_null());
        for (dir, id, budget) in [(&a, "a-private", 0), (&b, "b-private", 100)] {
            fs::write(
                dir.join("quota.json"),
                json!({"user_id":id,"remaining":budget}).to_string(),
            )
            .unwrap();
        }
        let (items, _, different) = rows(root, &live);
        assert!(
            different && items[0]["meter"]["left"] == 0.0 && items[1]["meter"]["left"] == 100.0
        );
        assert!(!json!(items).to_string().contains("private"));
        fs::write(
            b.join("quota.json"),
            br#"{"user_id":"a-private","remaining":2}"#,
        )
        .unwrap();
        assert!(!rows(root, &live).2);
        fs::write(b.join("quota.json"), br#"{"account_id":"b","remaining":2}"#).unwrap();
        assert!(!rows(root, &live).2);
        let exe = root.join("Moonrise.exe");
        let app = fake(&exe);
        let mut cfg = json!({});
        cfg["adaptive_quota_roots"][quota_key(&app, &exe)] = json!(b);
        assert_eq!(
            select_meter(&app, &exe, &cfg, &Sources::default())
                .1
                .unwrap()
                .left,
            2.
        );
        assert!(!available_root(&cfg, "different-client", &b));
        assert!(!available_root(&cfg, "different-client", root));
        assert!(!permitted(
            &cfg,
            "different-client",
            &b.join("billing"),
            &Default::default()
        ));
        if let Some(base) = super::root()
            .and_then(|d| d.parent().map(Path::to_owned))
            .filter(|b| {
                b.file_name()
                    .is_some_and(|s| s.eq_ignore_ascii_case(".agent-cockpit"))
            })
        {
            let claims = std::collections::HashSet::from([reg::home()
                .join(".moonrise")
                .to_string_lossy()
                .into_owned()]);
            let alternate = base.parent().unwrap().join(".moonrise/billing");
            assert!(!permitted(&cfg, "client", &alternate, &claims));
            let nested = reg::home().join(".local/share/moonrise");
            let claims = std::collections::HashSet::from([crate::discover::norm_path(
                &nested.to_string_lossy(),
            )]);
            let alternate = base.parent().unwrap().join(".local/share/moonrise/billing");
            assert!(!permitted(&cfg, "client", &alternate, &claims));
        }
        fs::remove_file(b.join("quota.json")).unwrap();
        assert!(select_meter(&app, &exe, &cfg, &Sources::default())
            .1
            .is_none());
        assert!(rows(root, &live).0[1]["meter"].is_null());
    }
}
