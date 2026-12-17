//! A saved account can own one additional client profile, allocated on its first separate launch.
use super::{snapshot_fresh, ProcInfo};
use crate::registry::{self as reg, AppDef};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::Duration,
};

static OPEN_LOCK: Mutex<()> = Mutex::new(());
pub fn root() -> PathBuf {
    reg::base_dir().join("independent-windows")
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}
pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}
pub fn under_root(path: &Path, base: &Path) -> bool {
    path_key(path)
        .strip_prefix(&path_key(base))
        .is_some_and(|tail| tail.starts_with('/'))
}

pub fn profile_argument(args: &[OsString]) -> Option<PathBuf> {
    for (i, arg) in args.iter().enumerate().skip(1) {
        let arg = arg.to_string_lossy();
        for flag in ["--client-profile", "--user-data-dir"] {
            let path = if arg == flag {
                args.get(i + 1).map(PathBuf::from)
            } else {
                arg.strip_prefix(flag)
                    .and_then(|s| s.strip_prefix('='))
                    .map(PathBuf::from)
            };
            if let Some(path) = path.filter(|p| p.is_absolute()) {
                return Some(path);
            }
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Client {
    WorkBuddy,
    MiniMax,
    ZCode,
    Raccoon,
    OpenCode,
    Trae,
    LegacyIde,
}
fn client(app: &AppDef, exe: &Path) -> Option<Client> {
    if crate::agent_capabilities::eligible(app) { return None; }
    if app.id.contains(['/', '\\', ':']) || app.id.contains("..") {
        return None;
    }
    match app.id.as_str() {
        "traework-cn" => Some(Client::Trae),
        "workbuddy" | "workbuddy-intl" => Some(Client::WorkBuddy),
        "minimax" => Some(Client::MiniMax),
        "zcode" => Some(Client::ZCode),
        "raccoon" => Some(Client::Raccoon),
        "opencode" => Some(Client::OpenCode),
        _ if legacy_ide(exe) => Some(Client::LegacyIde),
        _ => None,
    }
}

fn legacy_ide(exe: &Path) -> bool {
    let filename = exe.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if !["Antigravity IDE.exe", "Antigravity.exe"]
        .iter()
        .any(|n| filename.eq_ignore_ascii_case(n))
    {
        return false;
    }
    let Some(dir) = exe.parent() else {
        return false;
    };
    let doc = ["resources/app/product.json", "app/product.json"]
        .iter()
        .find_map(|file| {
            fs::read(dir.join(file))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        });
    let Some(version) = doc.as_ref().and_then(|d| d["ideVersion"].as_str()) else {
        return false;
    };
    let mut parts = version.trim().trim_start_matches('v').split('.');
    matches!(
        (
            parts.next().and_then(|s| s.parse::<u32>().ok()),
            parts.next().and_then(|s| s.parse::<u32>().ok())
        ),
        (Some(1), Some(_)) | (Some(2), Some(0..=5))
    )
}

fn browser_dir(kind: Client, dir: &Path) -> PathBuf {
    match kind {
        Client::WorkBuddy => dir.join("app"),
        Client::OpenCode => dir.join("desktop"),
        Client::Raccoon | Client::Trae | Client::LegacyIde => dir.to_owned(),
        _ => dir.join("electron"),
    }
}

fn command(kind: Client, exe: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(exe);
    super::scrub_env_pub(&mut cmd);
    let browser = browser_dir(kind, dir);
    if kind == Client::Raccoon {
        cmd.arg("--client-profile").arg(dir);
    } else {
        cmd.arg(format!("--user-data-dir={}", browser.display()));
    }
    match kind {
        Client::WorkBuddy => {
            cmd.env("WORKBUDDY_CONFIG_DIR", dir)
                .env("CODEBUDDY_CONFIG_DIR", dir)
                .env("WORKBUDDY_USER_DATA_DIR", &browser);
        }
        Client::MiniMax => {
            cmd.env("MINIMAX_DATA_DIR", dir).env("MAVIS_DATA_DIR", dir);
        }
        Client::ZCode => {
            let data = dir.join("data");
            cmd.env("ZCODE_DATA_BASE_DIR", &data)
                .env("ZCODE_DESKTOP_HOME_DIR", &data)
                .env("ZCODE_DESKTOP_USER_DATA_DIR", &browser)
                .env("ZCODE_DESKTOP_SESSION_DATA_DIR", browser.join("session"))
                .env(
                    "ZCODE_DESKTOP_APPLICATION_NAME",
                    format!(
                        "ZCode [{}]",
                        dir.file_name().unwrap_or_default().to_string_lossy()
                    ),
                );
        }
        Client::OpenCode => {
            cmd.env("OPENCODE_DESKTOP_TEST_ROOT", dir);
        }
        Client::LegacyIde | Client::Trae => {
            cmd.env_remove("VSCODE_PORTABLE")
                .env_remove("VSCODE_APPDATA")
                .arg("--new-window");
        }
        Client::Raccoon => {}
    }
    cmd
}

// The clients' packaged flags vary between versions. Verify the locally installed
// implementation before its first launch and invalidate on a package update.
fn installed_support(kind: Client, exe: &Path) -> bool {
    use std::io::Read;
    use std::sync::OnceLock;
    if kind == Client::LegacyIde {
        return legacy_ide(exe);
    }
    let Some(parent) = exe.parent() else {
        return false;
    };
    let (file, flags): (_, &[&str]) = match kind {
        Client::WorkBuddy => (
            "resources/app.asar",
            &["WORKBUDDY_CONFIG_DIR", "WORKBUDDY_USER_DATA_DIR"],
        ),
        Client::MiniMax => (
            "resources/app.asar",
            &["MINIMAX_DATA_DIR", "MAVIS_DATA_DIR"],
        ),
        Client::ZCode => (
            "resources/app.asar",
            &[
                "ZCODE_DATA_BASE_DIR",
                "ZCODE_DESKTOP_USER_DATA_DIR",
                "ZCODE_DESKTOP_SESSION_DATA_DIR",
                "ZCODE_DESKTOP_HOME_DIR",
            ],
        ),
        Client::Raccoon => (
            "resources/app.asar",
            &["--client-profile", ".raccoon-lab-client.json"],
        ),
        Client::OpenCode => (
            "resources/app.asar",
            &[
                "OPENCODE_DESKTOP_TEST_ROOT",
                "XDG_DATA_HOME",
                "XDG_CONFIG_HOME",
            ],
        ),
        Client::Trae => (
            "resources/app/out/main.js",
            &["VSCODE_APPDATA", "user-data-dir"],
        ),
        Client::LegacyIde => unreachable!(),
    };
    let path = parent.join(file);
    let Ok(meta) = fs::metadata(&path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    type Cache = HashMap<PathBuf, (std::time::SystemTime, u64, bool)>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((ts, size, supported)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&path)
    {
        if *ts == modified && *size == meta.len() {
            return *supported;
        }
    }
    let Ok(mut source) = fs::File::open(&path) else {
        return false;
    };
    let mut missing = flags.to_vec();
    let overlap = flags.iter().map(|s| s.len()).max().unwrap_or(1) - 1;
    let mut buf = vec![0; 256 * 1024 + overlap];
    let mut carry = 0;
    while !missing.is_empty() {
        let Ok(n) = source.read(&mut buf[carry..]) else {
            return false;
        };
        if n == 0 {
            break;
        }
        let end = carry + n;
        let chunk = String::from_utf8_lossy(&buf[..end]);
        missing.retain(|flag| !chunk.contains(*flag));
        carry = end.min(overlap);
        buf.copy_within(end - carry..end, 0);
    }
    let supported = missing.is_empty();
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path, (modified, meta.len(), supported));
    supported
}

fn folder(app: &AppDef) -> PathBuf {
    root().join(&app.id)
}
fn safe_dir(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() || reg::is_reparse_point(dir) {
        return Err("独立窗口目录不存在或已被重定向".into());
    }
    Ok(())
}
fn running(exe: &Path, dir: &Path, snap: &HashMap<u32, ProcInfo>) -> bool {
    let name = exe
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let visible = super::windowed_pids();
    snap.iter().any(|(pid, p)| {
        visible.contains(pid)
            && p.name == name
            && p.profile.as_ref().is_some_and(|v| same_path(v, dir))
    })
}
pub fn catalog(
    app: &AppDef,
    exe: Option<&Path>,
    snap: &HashMap<u32, ProcInfo>,
    cards: &[Value],
) -> Option<Value> {
    let exe = exe?;
    let kind = client(app, exe)?;
    if !installed_support(kind, exe) {
        return None;
    }
    let mut rows = Vec::new();
    let parent = folder(app);
    if let Ok(entries) = safe_dir(&root())
        .and_then(|_| safe_dir(&parent))
        .and_then(|_| fs::read_dir(parent).map_err(|e| e.to_string()))
    {
        for entry in entries.flatten() {
            let dir = entry.path();
            if safe_dir(&dir).is_err() {
                continue;
            }
            let file = entry.file_name();
            let Some(file) = file.to_str() else { continue };
            let visible = || running(exe, &browser_dir(kind, &dir), snap);
            if let Some(name) = file.strip_prefix("profile-") {
                rows.push(json!({"name":name, "legacy":true, "running":visible()}));
            } else if let Some(id) = file.strip_prefix("card-").filter(|id| valid_id(id)) {
                if let Some(card) = cards
                    .iter()
                    .find(|c| c["independent_profile_id"].as_str() == Some(id))
                {
                    rows.push(
                        json!({"account":card["name"], "name":card["name"], "running":visible()}),
                    );
                } else {
                    rows.push(json!({"orphan_dir":dir, "name":id, "running":visible()}));
                }
            }
        }
    }
    rows.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Some(Value::Array(rows))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn account_folder(app_id: &str, name: &str) -> Result<String, String> {
    let _guard = crate::commands::cmd_guard();
    // Dedicated account stores serialize rename, removal and credential updates separately.
    let product_lock = match app_id {
        crate::zcode::APP => Some(&crate::zcode::LOCK),
        crate::antigravity::APP => Some(&crate::antigravity::LOCK),
        _ => None,
    };
    let _product_guard = product_lock.map(|lock| lock.lock().unwrap_or_else(|e| e.into_inner()));
    let mut meta = reg::find_instance(app_id, name).ok_or("账号卡已改名或删除，请刷新后重试")?;
    let id = match meta.get("independent_profile_id") {
        Some(value) => value
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or("该账号的独立档案标识无效")?
            .to_owned(),
        None => {
            let id = crate::remote::random_hex(16)?;
            meta["independent_profile_id"] = json!(id);
            reg::save_instance_checked(app_id, &meta)?;
            id
        }
    };
    Ok(format!("card-{id}"))
}

/// 这张卡的独立档案目录（`independent-windows/<app>/card-<id>`）。没有分配过就先分配
/// 一个 32 位十六进制 id 写回卡片——浏览器授权登录要用它把登录态落到"这个号自己的窗口"里。
pub fn card_dir(app_id: &str, name: &str) -> Result<PathBuf, String> {
    let app = reg::app_def(app_id).ok_or("程序未登记")?;
    let leaf = account_folder(app_id, name)?;
    let dir = folder(&app).join(leaf);
    fs::create_dir_all(&dir).map_err(|e| format!("建独立窗口目录失败：{e}"))?;
    safe_dir(&dir)?;
    Ok(dir)
}

/// Trae CN 的"默认启动窗口"写在档案自己的 `User/settings.json` 里
/// （`window.startupWindowType`：`agent` / `ide`）。不带这个键的新档案会落到
/// solo|IDE 窗口——2026-12-14 用户报的就是这个。只在缺失时补，用户自己改成 IDE
/// 之后不会被每次打开又掰回来。
pub fn ensure_trae_agent_window(dir: &Path) -> Result<(), String> {
    let file = dir.join("User").join("settings.json");
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建设置目录失败：{e}"))?;
    }
    let mut obj: serde_json::Map<String, Value> = fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if obj.contains_key("window.startupWindowType") {
        return Ok(());
    }
    obj.insert("window.startupWindowType".into(), json!("agent"));
    let text = serde_json::to_vec_pretty(&Value::Object(obj))
        .map_err(|e| format!("序列化 settings.json 失败：{e}"))?;
    fs::write(&file, text).map_err(|e| format!("写 settings.json 失败：{e}"))
}

pub fn open(app_id: &str, name: &str, action: &str) -> Result<String, String> {    let _guard = OPEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let app = reg::app_def(app_id).ok_or("程序未登记")?;
    let exe = reg::resolve_exe(&app).ok_or("未找到客户端")?;
    let kind = client(&app, &exe).ok_or("此版本没有独立登录窗口")?;
    if !installed_support(kind, &exe) {
        return Err("此客户端版本未识别到独立账号档案支持".into());
    }
    if let Some(reason) = reg::bad_account_name(name) {
        return Err(reason);
    }
    if name != name.trim() {
        return Err("窗口名首尾不能有空格".into());
    }
    let account = action == "profile_start_account";
    let create = account || action == "profile_create";
    let leaf = if account {
        account_folder(app_id, name)?
    } else {
        format!("profile-{name}")
    };
    let parent = folder(&app);
    if create {
        for path in [root(), parent.clone()] {
            match fs::create_dir(&path) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.to_string()),
                _ => safe_dir(&path)?,
            }
        }
    }
    safe_dir(&root())?;
    safe_dir(&parent)?;
    let dir = parent.join(leaf);
    if create && !(account && dir.is_dir()) {
        fs::create_dir(&dir).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                "同名窗口已存在，请从列表打开".to_string()
            } else {
                e.to_string()
            }
        })?;
    }
    safe_dir(&dir)?;
    if kind == Client::Trae {
        // 新档案默认开 Agent 窗口（2026-12-14 用户要求）：缺 window.startupWindowType
        // 的新档案会落到 solo|IDE 窗口，看着像"没登录"
        let _ = ensure_trae_agent_window(&dir);
    }
    let browser = browser_dir(kind, &dir);
    if running(&exe, &browser, &snapshot_fresh()) {
        return Ok(format!("「{name}」已在运行"));
    }
    if kind == Client::Raccoon {
        const MARKER: &[u8] = b"{\"application\":\"@raccoon/office-desktop\",\"version\":1}\n";
        let marker = dir.join(".raccoon-lab-client.json");
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(MARKER).map_err(|e| e.to_string())?;
            }
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && !reg::is_reparse_point(&marker)
                    && fs::read(&marker).is_ok_and(|v| v == MARKER) => {}
            Err(e) => return Err(format!("独立档案标记无效：{e}")),
        }
    }
    let mut cmd = command(kind, &exe, &dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(super::DETACHED_PROCESS | super::CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map_err(|e| format!("启动失败：{e}"))?;
    for _ in 0..16 {
        super::invalidate_caches();
        thread::sleep(Duration::from_millis(450));
        if running(&exe, &browser, &snapshot_fresh()) {
            return Ok(format!("已打开「{name}」。首次使用请在客户端内登录。"));
        }
    }
    Err("已发送启动请求，尚未确认该档案的进程归属。档案已保留。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_accounts_have_distinct_launch_arguments_and_identity_paths() {
        for kind in [
            Client::WorkBuddy,
            Client::ZCode,
            Client::MiniMax,
            Client::OpenCode,
            Client::Raccoon,
            Client::Trae,
            Client::LegacyIde,
        ] {
            for name in ["账号 1", "账号 10"] {
                let root = std::env::temp_dir().join(name);
                let cmd = command(kind, Path::new("client.exe"), &root);
                let args = std::iter::once(cmd.get_program())
                    .chain(cmd.get_args())
                    .map(OsString::from)
                    .collect::<Vec<_>>();
                assert_eq!(profile_argument(&args), Some(browser_dir(kind, &root)));
                let env: HashMap<_, _> = cmd
                    .get_envs()
                    .filter_map(|(k, v)| v.map(|v| (k.to_str().unwrap(), PathBuf::from(v))))
                    .collect();
                let key = match kind {
                    Client::WorkBuddy => "WORKBUDDY_CONFIG_DIR",
                    Client::MiniMax => "MINIMAX_DATA_DIR",
                    Client::ZCode => "ZCODE_DATA_BASE_DIR",
                    Client::OpenCode => "OPENCODE_DESKTOP_TEST_ROOT",
                    _ => continue,
                };
                assert!(env[key].starts_with(&root));
            }
        }
    }
    #[test]
    fn positional_paths_and_sibling_prefixes_do_not_identify_an_account() {
        let root = std::env::temp_dir().join("A");
        let sibling = std::env::temp_dir().join("A 2");
        let args = [
            "client".into(),
            root.as_os_str().into(),
            "--user-data-dir".into(),
            sibling.as_os_str().into(),
        ];
        let owned = profile_argument(&args).unwrap();
        assert!(!same_path(&owned, &root));
        assert!(!under_root(&owned, &root));
    }
}
