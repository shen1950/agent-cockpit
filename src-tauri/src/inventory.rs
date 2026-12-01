// 程序盘点与 AI 分类分离：先保留线索，再由可解释的本地规则/人工决定收录。
// 不启动候选、不读取登录态、不上传软件清单；未知产品只进入待确认区。
#[path = "discovery_classifier.rs"]
pub(crate) mod classifier;

use crate::discover::norm;
use crate::registry::{self as reg, home, AppDef};
use classifier::{Candidate, KnownProduct, ProgramTrace, RuleSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static DISCOVERY_IO: Mutex<()> = Mutex::new(());
const MAX_TRACES: usize = 20000;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct DiscoveryStore {
    version: u32,
    scanned_at: String,
    traces: Vec<ProgramTrace>,
    decisions: BTreeMap<String, String>,
    launchers: BTreeMap<String, String>,
    probe_error: String,
}

pub fn snapshot_file() -> PathBuf { reg::base_dir().join("inventory.json") }
fn state_file() -> PathBuf { reg::base_dir().join("discovery-state.json") }
fn rules_file() -> PathBuf { reg::base_dir().join("discovery-rules.json") }

// 一次受限只读探测。每条 JSON 都保留来源、产品元数据及原快捷方式入口。
// 参数只形成摘要作为身份键，绝不将原始命令行（可能包含令牌）持久化。
fn probe_script() -> &'static str {
    r#"[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference='SilentlyContinue'
$seen=@{}; $meta=@{}; $count=0
function Emit($kind,$name,$path,$launch='',$entry='',$publisher='',$package='') {
  if (-not $name -or -not $path -or $script:count -ge 20000) { return }
  $key=($kind+'|'+$name+'|'+$path+'|'+$entry).ToLowerInvariant()
  if ($script:seen.ContainsKey($key)) { return }; $script:seen[$key]=1
  $description=''; $product=''
  if ([IO.Path]::GetExtension($path) -ieq '.exe' -and [IO.File]::Exists($path)) {
    if (-not $script:meta.ContainsKey($path)) {
      try { $v=[Diagnostics.FileVersionInfo]::GetVersionInfo($path); $script:meta[$path]=@($v.FileDescription,$v.CompanyName,$v.ProductName) } catch { $script:meta[$path]=@('','','') }
    }
    $v=$script:meta[$path]; $description=[string]$v[0]; $product=[string]$v[2]
    if (-not $publisher) { $publisher=[string]$v[1] }
  }
  $script:count++
  [pscustomobject]@{source=$kind;name=[string]$name;path=[string]$path;launch=[string]$launch;entry_key=[string]$entry;description=($description+' '+$product).Trim();publisher=[string]$publisher;package_id=[string]$package;executable=$false} | ConvertTo-Json -Compress
}
$roots=@('HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*','HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*','HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*')
foreach ($root in $roots) {
  Get-ItemProperty $root | ForEach-Object {
    $n=$_.DisplayName
    if ($n) { Emit 'registry' $n $_.DisplayIcon '' '' $_.Publisher; if ($_.InstallLocation) { Emit 'registry' $n $_.InstallLocation '' '' $_.Publisher } }
  }
}
$sh=$null
try { $sh=New-Object -ComObject WScript.Shell -ErrorAction Stop } catch { [pscustomobject]@{source='error';name='快捷方式来源不可用';path=$_.Exception.Message} | ConvertTo-Json -Compress }
if ($sh) {
  $dirs=@("$env:APPDATA\Microsoft\Windows\Start Menu\Programs","$env:ProgramData\Microsoft\Windows\Start Menu\Programs","$env:PUBLIC\Desktop",[Environment]::GetFolderPath('Desktop')) | Select-Object -Unique
  foreach ($dir in $dirs) {
    $linkParams=@{LiteralPath=$dir;Filter='*.lnk';File=$true}
    if ($dir -like '*Start Menu\Programs') { $linkParams.Recurse=$true }
    Get-ChildItem @linkParams | Select-Object -First 4000 | ForEach-Object {
      try {
        $s=$sh.CreateShortcut($_.FullName); $target=[string]$s.TargetPath; $entry=''
        if ($s.Arguments) { $sha=[Security.Cryptography.SHA256]::Create(); try { $entry=([BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes([string]$s.Arguments)))).Replace('-','') } finally { $sha.Dispose() } }
        Emit 'shortcut' $_.BaseName $target $_.FullName $entry
      } catch {}
    }
  }
}
$extra=@($env:COCKPIT_SCAN_ROOTS | ConvertFrom-Json)
$installRoots=@("$env:LOCALAPPDATA\Programs","$env:LOCALAPPDATA\LenovoSoftstore\Install","$env:SystemDrive\LenovoSoftstore\Install",$env:ProgramFiles,${env:ProgramFiles(x86)})+$extra
foreach ($dir in ($installRoots | Select-Object -Unique)) {
  if (-not $dir -or -not [IO.Directory]::Exists($dir)) { continue }
  Get-ChildItem -LiteralPath $dir -Directory | Select-Object -First 500 | ForEach-Object { Emit 'directory' $_.Name $_.FullName }
  if ($extra -contains $dir) { Get-ChildItem -LiteralPath $dir -Filter '*.exe' -File | Select-Object -First 500 | ForEach-Object { Emit 'portable' $_.BaseName $_.FullName } }
}
Get-ChildItem -LiteralPath "$env:APPDATA\npm" -Filter '*.cmd' -File | Select-Object -First 1000 | ForEach-Object { Emit 'cli' $_.BaseName $_.FullName }
# 仅枚举用户 PATH 的启动脚本；不执行 Get-Command 命中的程序，也不遍历系统目录。
foreach ($dir in (($env:PATH -split ';') | Select-Object -Unique | Select-Object -First 64)) {
  if (-not $dir -or $dir -like "$env:WINDIR*" -or -not [IO.Directory]::Exists($dir)) { continue }
  Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Extension -in '.cmd','.bat','.exe' } | Select-Object -First 100 | ForEach-Object { Emit 'path' $_.BaseName $_.FullName }
}
Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.Path } | Select-Object -First 300 | ForEach-Object { Emit 'process' $_.ProcessName $_.Path }
Get-AppxPackage | Select-Object -First 500 | ForEach-Object {
  $pkg=$_; Emit 'package' $pkg.Name $pkg.InstallLocation '' '' $pkg.Publisher $pkg.PackageFamilyName
  try {
    $manifest=Join-Path $pkg.InstallLocation 'AppxManifest.xml'
    [xml]$xml=[IO.File]::ReadAllText($manifest)
    foreach ($app in $xml.Package.Applications.Application) {
      if (-not $app.Executable -or -not $app.Id) { continue }
      $exe=Join-Path $pkg.InstallLocation ([string]$app.Executable)
      $n=[string]$app.VisualElements.DisplayName
      if (-not $n -or $n -like 'ms-resource:*') { $n=$pkg.Name }
      Emit 'package-entry' $n $exe ('shell:AppsFolder\'+$pkg.PackageFamilyName+'!'+$app.Id) ([string]$app.Id) $pkg.Publisher $pkg.PackageFamilyName
    }
  } catch {}
}
"#
}

pub(crate) fn trace_exe(raw: &str) -> Option<PathBuf> {
    let mut s = raw.trim().trim_matches('"').trim().to_string();
    if let Some((head, tail)) = s.rsplit_once(',') {
        if tail.trim().parse::<i32>().is_ok() { s = head.trim().trim_matches('"').to_string(); }
    }
    let p = PathBuf::from(s);
    if !p.is_absolute() || !p.is_file() { return None; }
    let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "exe" | "cmd" | "bat").then_some(p)
}

fn directory_exe(name: &str, raw: &str) -> Option<PathBuf> {
    let root = PathBuf::from(raw.trim().trim_matches('"'));
    if !root.is_absolute() || !root.is_dir() || reg::is_reparse_point(&root) { return None; }
    let mut stems = vec![norm(name)];
    if let Some(leaf) = root.file_name().and_then(|s| s.to_str()) { stems.push(norm(leaf)); }
    for app in reg::apps() {
        if stems.contains(&norm(&app.name)) || stems.contains(&norm(&app.id)) {
            if let Some(stem) = Path::new(&reg::exe_name(&app)).file_stem().and_then(|s| s.to_str()) { stems.push(norm(stem)); }
        }
    }
    let mut dirs = std::collections::VecDeque::from([(root, 0)]);
    let mut budget = 512;
    while let Some((dir, depth)) = dirs.pop_front() {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            if budget == 0 { return None; } budget -= 1;
            let p = entry.path();
            if reg::is_reparse_point(&p) { continue; }
            if p.is_dir() {
                if depth < 2 { dirs.push_back((p, depth + 1)); }
            } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && p.file_stem().is_some_and(|s| stems.contains(&norm(&s.to_string_lossy()))) {
                return Some(p);
            }
        }
    }
    None
}

fn parse_probe(text: &str) -> Result<(Vec<ProgramTrace>, String), String> {
    let mut traces = Vec::new();
    let mut warnings = Vec::new();
    let mut directories: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
    let mut directory_budget = 128usize;
    for line in text.lines().take(MAX_TRACES + 100) {
        let Ok(mut t) = serde_json::from_str::<ProgramTrace>(line.trim()) else { continue };
        if t.source == "error" { warnings.push(t.name); continue; }
        if t.name.is_empty() || t.path.is_empty() || t.name.len() > 1024 || t.path.len() > 32768 { continue; }
        // 无论是否像 AI 都保留；目录线索不伪装为可执行程序。
        let executable = trace_exe(&t.path).or_else(|| {
            if let Some(saved) = directories.get(&t.path) { return saved.clone(); }
            if directory_budget == 0 { return None; }
            directory_budget -= 1;
            let found = directory_exe(&t.name, &t.path);
            directories.insert(t.path.clone(), found.clone());
            found
        });
        if let Some(exe) = executable { t.path = exe.to_string_lossy().into_owned(); t.executable = true; }
        if !t.launch.is_empty() && !valid_shortcut(&t.launch) && !valid_package_entry(&t.launch) {
            t.launch.clear();
            // 不得丢掉参数后把宿主 exe 当成等价入口自动执行。
            if !t.entry_key.is_empty() { t.executable = false; }
        }
        traces.push(t);
    }
    if traces.is_empty() { return Err("程序来源未返回可用记录，保留上次结果，不报告为全部卸载".into()); }
    Ok((traces, warnings.join("；")))
}

fn probe() -> Result<(Vec<ProgramTrace>, String), String> {
    let mut c = std::process::Command::new("powershell");
    c.env("COCKPIT_SCAN_ROOTS", json!(crate::discover::ai_install_roots()).to_string());
    // 脚本只有固定 ASCII 代码，中文来自系统返回值；不拼用户命令。
    c.args(["-NoProfile", "-NonInteractive", "-Command", probe_script()]);
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    use std::io::Read;
    c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    let mut child = c.spawn().map_err(|e| format!("程序盘点无法启动：{e}"))?;
    let stdout = child.stdout.take().ok_or("无法读取盘点结果")?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(32 * 1024 * 1024).read_to_end(&mut bytes).map(|_| bytes)
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed().as_secs() < 45 => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill(); let _ = child.wait(); let _ = reader.join();
                return Err("程序盘点超时或被系统中止，保留上次结果".into());
            }
        }
    };
    let stdout = reader.join().map_err(|_| "盘点结果读取中止")?.map_err(|e| e.to_string())?;
    if !status.success() || stdout.len() >= 32 * 1024 * 1024 { return Err("程序盘点未完整完成，保留上次结果".into()); }
    parse_probe(&String::from_utf8_lossy(&stdout))
}

pub(crate) fn valid_package_entry(raw: &str) -> bool {
    let Some(id) = raw.strip_prefix("shell:AppsFolder\\") else { return false };
    id.len() <= 512 && id.matches('!').count() == 1
        && id.split('!').all(|s| !s.is_empty())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '!'))
}

fn valid_shortcut(raw: &str) -> bool {
    let path = Path::new(raw);
    path.is_absolute() && path.is_file() && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
}

fn read_store() -> Result<DiscoveryStore, String> {
    let path = state_file();
    if !path.exists() { return Ok(DiscoveryStore { version: 1, ..Default::default() }); }
    let bytes = fs::read(&path).map_err(|e| format!("发现记录读取失败：{e}"))?;
    let store: DiscoveryStore = serde_json::from_slice(&bytes).map_err(|_| "发现记录格式损坏，未覆盖原文件".to_string())?;
    if store.version != 1 { return Err("发现记录版本不支持，未覆盖原文件".into()); }
    Ok(store)
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let parent = path.parent().ok_or("缺少存储目录")?;
    fs::create_dir_all(parent).map_err(|e| format!("无法创建发现记录目录：{e}"))?;
    // tempfile::persist 使用同目录替换；先完整写入并同步，失败时不截断原记录。
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), value).map_err(|e| e.to_string())?;
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| format!("发现记录保存失败：{}", e.error))?;
    Ok(())
}

fn load_rules() -> (RuleSet, String) {
    let mut rules = classifier::bundled_rules();
    let path = rules_file();
    if !path.exists() { return (rules, String::new()); }
    let local = fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|s| classifier::parse_rules(&s));
    match local {
        Ok(local) => {
            for rule in local.rules {
                rules.rules.retain(|r| r.id != rule.id);
                rules.rules.push(rule);
            }
            (rules, String::new())
        }
        Err(e) => (rules, format!("本地规则未载入：{e}；不会据此撤销现有收录")),
    }
}

fn known_products() -> Vec<KnownProduct> {
    reg::apps().into_iter().chain(reg::custom_apps()).map(|a| KnownProduct {
        id: a.id, name: a.name,
        exe_names: a.exes.iter().filter_map(|p| Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned())).collect(),
    }).collect()
}

fn classify_store(store: &DiscoveryStore, rules: &RuleSet) -> Vec<Candidate> {
    // 分类器只看身份元数据；真实入口是路径/包标识，不是待拆分的命令行。
    // 防止 C:\\ProgramData\\...\\Start Menu\\... 被空格切断，或原参数进入候选缓存。
    let mut metadata = store.traces.clone();
    for trace in &mut metadata { trace.launch.clear(); }
    let mut candidates = classifier::classify(&metadata, &known_products(), rules, &store.decisions);
    let legacy = reg::discovered();
    for candidate in &mut candidates {
        if candidate.status == "pending" && candidate.decision.is_empty() && legacy.iter().any(|a|
            !a.id.starts_with("auto-inventory-") && a.name == candidate.name
            && a.exes.first().is_some_and(|p| crate::discover::norm_path(p) == crate::discover::norm_path(&candidate.path))) {
            candidate.status = "recognized".into();
            candidate.reasons.push("沿用历史已收录记录；未新增账号隔离能力".into());
        }
        candidate.launch = store.traces.iter().filter(|t|
            norm(&t.name) == norm(&candidate.name)
            && crate::discover::norm_path(&t.path) == crate::discover::norm_path(&candidate.path)
            && (candidate.entry_key.is_empty() || t.entry_key.eq_ignore_ascii_case(&candidate.entry_key)))
            .find(|t| !t.launch.is_empty())
            .map(|t| t.launch.clone()).unwrap_or_default();
    }
    candidates
}

fn candidate_app(c: &Candidate, previous: &[AppDef]) -> AppDef {
    // 已收录记录保持旧 id，避免一次架构升级打断原有列表顺序/引用。
    let old = previous.iter().find(|a| a.id == c.id).or_else(|| previous.iter().find(|a|
        !a.id.starts_with("auto-inventory-") && a.name == c.name
        && a.exes.first().is_some_and(|p| crate::discover::norm_path(p) == crate::discover::norm_path(&c.path))));
    AppDef {
        id: old.map(|a| a.id.clone()).unwrap_or_else(|| c.id.clone()),
        name: c.name.clone(),
        kind: if Path::new(&c.path).extension().is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat")) { "cli" } else { "plain" }.into(),
        exes: vec![c.path.clone()], env: String::new(), discovered: true,
        isolatable: false, profile: None, first_seen: 0, seen: false,
    }
}

fn apps_for(candidates: &[Candidate], skip: &HashSet<String>, previous: &[AppDef]) -> Vec<(AppDef, String)> {
    candidates.iter().filter(|c| c.status == "recognized" && c.executable && trace_exe(&c.path).is_some())
        .filter(|c| {
            // 只有已有明确产品认领时才按旧的 exe 键去重；共享宿主中的不同新入口不互吞。
            !c.known_id.as_ref().is_some_and(|_| crate::discover::claimed_by_manual(skip, &c.name, &c.path))
        })
        .map(|c| (candidate_app(c, previous), c.launch.clone())).collect()
}

fn forget_rejected(candidates: &[Candidate]) -> Result<(), String> {
    for app in reg::discovered() {
        if candidates.iter().any(|c| c.status != "recognized" && (c.id == app.id
            || (!app.id.starts_with("auto-inventory-") && app.name == c.name
                && app.exes.first().is_some_and(|p| crate::discover::norm_path(p) == crate::discover::norm_path(&c.path))))) {
            // 只摘发现记录，不删除软件、账号或档案。缺失但未被排除的历史记录仍保留。
            reg::forget_discovered_checked(&app.id)?;
        }
    }
    Ok(())
}

fn repair_known(store: &mut DiscoveryStore, candidates: &[Candidate]) -> Result<Vec<Value>, String> {
    let mut repaired = Vec::new();
    let known: Vec<_> = reg::apps().into_iter().chain(reg::custom_apps()).collect();
    for app in known.into_iter().filter(|a| reg::resolve_exe(a).is_none()) {
        let matches: Vec<_> = candidates.iter().filter(|c| c.status == "recognized" && c.executable
            && c.known_id.as_deref() == Some(app.id.as_str()) && trace_exe(&c.path).is_some()).collect();
        // 多入口或多安装不能随意挑一个顶掉内置条目。
        if matches.len() != 1 { continue; }
        let candidate = matches[0];
        reg::set_exe_override_checked(&app.id, &candidate.path)?;
        if !candidate.launch.is_empty() { store.launchers.insert(app.id.clone(), candidate.launch.clone()); }
        repaired.push(json!({"id":app.id,"name":candidate.name,"path":candidate.path}));
    }
    Ok(repaired)
}

fn sync_candidates(store: &mut DiscoveryStore, candidates: &[Candidate]) -> Result<(Vec<Value>, Vec<Value>), String> {
    forget_rejected(candidates)?;
    let repaired = repair_known(store, candidates)?;
    let previous = reg::discovered();
    let skip = reg::local_claimed_names();
    let mut kept = Vec::new(); let mut collected = Vec::new();
    for (app, launch) in apps_for(candidates, &skip, &previous) {
        if !launch.is_empty() { store.launchers.insert(app.id.clone(), launch); }
        if !previous.iter().any(|p| p.id == app.id) { collected.push(json!({"app":app.id,"name":app.name,"path":app.exes[0]})); }
        kept.push(app);
    }
    reg::set_discovered_checked(kept)?;
    Ok((repaired, collected))
}

fn view_of(store: &DiscoveryStore, candidates: &[Candidate], rules_error: &str) -> Value {
    let mut counts = BTreeMap::<String, usize>::new();
    for c in candidates { *counts.entry(c.status.clone()).or_default() += 1; }
    json!({"ok":true,"candidates":candidates,"counts":counts,"scanned_at":store.scanned_at,
        "rules_path":rules_file().to_string_lossy(),"rules_error":rules_error,"probe_error":store.probe_error,
        "local_only":true,"schema_version":1})
}

pub(crate) fn record_commit_error(error: &str) {
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    if let Ok(mut store) = read_store() { store.probe_error = error.into(); let _ = write_json(&state_file(), &store); }
}

pub fn discovery_view() -> Value {
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    match read_store() {
        Ok(store) => { let (rules, error) = load_rules(); view_of(&store, &classify_store(&store, &rules), &error) }
        Err(e) => json!({"ok":false,"msg":e}),
    }
}

// 侧栏重扫与盘点共用同一引擎，只有 recognized 才会进入产品列表。
pub(crate) fn discovery_apps(skip: &HashSet<String>) -> Vec<AppDef> {
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    let Ok(mut store) = read_store() else { return reg::discovered() };
    match probe() {
        Ok((traces, warning)) => { store.traces = traces; store.probe_error = warning; store.scanned_at = chrono::Local::now().to_rfc3339(); }
        Err(e) => { store.probe_error = e; let _ = write_json(&state_file(), &store); return reg::discovered(); }
    }
    let (rules, error) = load_rules();
    if !error.is_empty() { let _ = write_json(&state_file(), &store); return reg::discovered(); }
    let candidates = classify_store(&store, &rules);
    if let Err(e) = repair_known(&mut store, &candidates) {
        store.probe_error = e; let _ = write_json(&state_file(), &store); return reg::discovered();
    }
    // 修好内置路径后重新取认领键。保留传入集合里的本程序保留项。
    let mut current_skip = reg::local_claimed_names(); current_skip.extend(skip.iter().cloned());
    let apps = apps_for(&candidates, &current_skip, &reg::discovered());
    for (app, launch) in &apps {
        if !launch.is_empty() { store.launchers.insert(app.id.clone(), launch.clone()); }
    }
    if write_json(&state_file(), &store).is_err() { return reg::discovered(); }
    if let Err(e) = forget_rejected(&candidates) {
        store.probe_error = e; let _ = write_json(&state_file(), &store); return reg::discovered();
    }
    apps.into_iter().map(|(app, _)| app).collect()
}

pub(crate) fn launch_entry(app_id: &str) -> Result<Option<PathBuf>, String> {
    // 不接收前端任意路径/命令。账本损坏不能降级执行丢参数的宿主。
    let store = read_store()?;
    let Some(raw) = store.launchers.get(app_id) else { return Ok(None) };
    let path = PathBuf::from(raw);
    // 已收录后若原入口被删除，仍交给启动层报错，不能降级执行丢参数的宿主。
    if valid_package_entry(raw) || (path.is_absolute() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
        Ok(Some(path))
    } else { Err("原始启动入口记录不可用，请重新盘点，未降级启动共享宿主".into()) }
}

fn stale_paths(candidates: &[Candidate]) -> Vec<Value> {
    reg::apps().into_iter().filter(|a| reg::resolve_exe(a).is_none()).map(|a| {
        let found: Vec<_> = candidates.iter().filter(|c| c.known_id.as_deref() == Some(a.id.as_str()) && c.executable).map(|c| c.path.clone()).collect();
        json!({"id":a.id,"name":a.name,"recorded":a.exes,"found_at":found,"has_profile":reg::profile_dir(&a.id).is_some_and(|p| p.exists())})
    }).collect()
}

pub fn scan() -> Value {
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    let mut store = match read_store() { Ok(s) => s, Err(e) => return json!({"ok":false,"msg":e}) };
    let (traces, warning) = match probe() {
        Ok(result) => result,
        Err(e) => { store.probe_error = e.clone(); let _ = write_json(&state_file(), &store); return json!({"ok":false,"msg":e}); }
    };
    store.traces = traces; store.probe_error = warning; store.scanned_at = chrono::Local::now().to_rfc3339();
    let (rules, rules_error) = load_rules();
    let candidates = classify_store(&store, &rules);
    let current: BTreeMap<String, Vec<String>> = candidates.iter().filter(|c| c.status == "recognized")
        .map(|c| (c.id.clone(), vec![format!("{}:{}", c.name, c.path)])).collect();
    let previous: BTreeMap<String, Vec<String>> = fs::read(snapshot_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let new: Vec<_> = candidates.iter().filter(|c| c.status == "recognized" && !previous.contains_key(&c.id)).map(|c| c.name.clone()).collect();
    let gone: Vec<_> = previous.iter().filter(|(k,_)| !current.contains_key(*k)).map(|(k,v)|
        v.first().and_then(|s| s.split_once(':').map(|(name,_)| name.to_string())).unwrap_or_else(|| k.clone())).collect();
    let stale = stale_paths(&candidates);
    // 先保存完整候选与人工决定；坏规则/保存失败不能被当成卸载或静默丢决定。
    if let Err(e) = write_json(&state_file(), &store) { return json!({"ok":false,"msg":e}); }
    let (repaired, collected) = if rules_error.is_empty() {
        match sync_candidates(&mut store, &candidates) { Ok(v) => v, Err(e) => return json!({"ok":false,"msg":e}) }
    } else { (Vec::new(), Vec::new()) };
    if let Err(e) = write_json(&state_file(), &store) { return json!({"ok":false,"msg":e}); }
    if rules_error.is_empty() { if let Err(e) = write_json(&snapshot_file(), &current) { return json!({"ok":false,"msg":e}); } }
    let cat_path = home().join(".agents/catalog.json");
    let catalog_count = fs::read(&cat_path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|c| c["agents"].as_array().map(Vec::len)).unwrap_or(0);
    json!({"ok":rules_error.is_empty(),"msg":rules_error,"detected":current.len(),"total_programs":candidates.len(),"new":new,"gone":if rules_error.is_empty(){gone}else{Vec::new()},
        "first_run":previous.is_empty(),"stale_paths":stale,"repaired":repaired,"collected":collected,
        "catalog":{"loaded":catalog_count,"path":cat_path.to_string_lossy()},"detail":current,
        "discovery":view_of(&store,&candidates,&rules_error)})
}

pub fn handle_action(payload: &Value) -> Option<Value> {
    let action = payload["action"].as_str()?;
    if action == "discovery_view" { return Some(discovery_view()); }
    if !matches!(action, "discovery_decide" | "discovery_rules") { return None; }
    Some(change_review(payload))
}

fn change_review(payload: &Value) -> Value {
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    let mut store = match read_store() { Ok(s) => s, Err(e) => return json!({"ok":false,"msg":e}) };
    let (mut rules, error) = load_rules();
    if !error.is_empty() { return json!({"ok":false,"msg":error}); }
    if payload["action"] == "discovery_rules" {
        let patch = match classifier::parse_rules(&payload["rules"].to_string()) { Ok(r) => r, Err(e) => return json!({"ok":false,"msg":e}) };
        let mut local = if rules_file().exists() {
            match fs::read_to_string(rules_file()).map_err(|e| e.to_string()).and_then(|s| classifier::parse_rules(&s)) {
                Ok(r) => r, Err(e) => return json!({"ok":false,"msg":e}),
            }
        } else { RuleSet { version: 1, rules: Vec::new() } };
        for rule in patch.rules { local.rules.retain(|r| r.id != rule.id); local.rules.push(rule); }
        let local = match serde_json::to_string(&local).map_err(|e| e.to_string()).and_then(|s| classifier::parse_rules(&s)) { Ok(r) => r, Err(e) => return json!({"ok":false,"msg":e}) };
        if let Err(e) = write_json(&rules_file(), &local) { return json!({"ok":false,"msg":e}); }
        rules = load_rules().0;
    } else {
        let id = payload["id"].as_str().unwrap_or("");
        let decision = payload["decision"].as_str().unwrap_or("");
        if !matches!(decision, "include" | "exclude" | "reset") { return json!({"ok":false,"msg":"审核决定不合法"}); }
        let candidates = classify_store(&store, &rules);
        let Some(candidate) = candidates.iter().find(|c| c.id == id) else { return json!({"ok":false,"msg":"候选已变化，请刷新后重试"}); };
        if decision == "include" && (!candidate.executable || trace_exe(&candidate.path).is_none() || (candidate.status == "excluded" && candidate.decision != "exclude")) {
            return json!({"ok":false,"msg":"此线索没有有效启动入口，或属于辅助程序，不能直接收录"});
        }
        if decision == "exclude" && candidate.known_id.is_some() { return json!({"ok":false,"msg":"此程序由现有产品清单管理，不在候选审核中移除"}); }
        if decision == "reset" { store.decisions.remove(id); } else { store.decisions.insert(id.into(), decision.into()); }
    }
    let candidates = classify_store(&store, &rules);
    if let Err(e) = write_json(&state_file(), &store) { return json!({"ok":false,"msg":e}); }
    if let Err(e) = sync_candidates(&mut store, &candidates) { return json!({"ok":false,"msg":e}); }
    if let Err(e) = write_json(&state_file(), &store) { return json!({"ok":false,"msg":e}); }
    let mut result = view_of(&store, &candidates, "");
    result["msg"] = json!("发现规则/审核决定已保存在本机；未移动或删除程序及账号文件");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_exe_strips_icon_index_and_requires_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("Foo.exe"); fs::write(&exe, b"x").unwrap();
        assert_eq!(trace_exe(&format!("{},0",exe.display())),Some(exe.clone()));
        assert_eq!(trace_exe(&format!("\"{}\"",exe.display())),Some(exe));
        assert!(trace_exe(&tmp.path().to_string_lossy()).is_none());
        assert!(trace_exe("relative.exe").is_none());
    }

    #[test]
    fn directory_exe_prefers_named_entry_and_ignores_uninstaller() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("AStudio")).unwrap();
        fs::write(tmp.path().join("Uninstall AStudio.exe"),b"x").unwrap();
        let exe = tmp.path().join("AStudio/AStudio.exe"); fs::write(&exe,b"x").unwrap();
        assert_eq!(directory_exe("AStudio",&tmp.path().to_string_lossy()),Some(exe));
    }

    #[test]
    fn unknown_trace_is_retained_and_pipe_in_name_is_not_a_delimiter() {
        let tmp = tempfile::tempdir().unwrap(); let exe=tmp.path().join("Unknown.exe"); fs::write(&exe,b"x").unwrap();
        let text=json!({"source":"registry","name":"New | Unknown","path":exe}).to_string();
        let (traces,_) = parse_probe(&text).unwrap();
        assert_eq!(traces[0].name,"New | Unknown"); assert!(traces[0].executable);
    }

    #[test]
    fn package_launch_entry_is_a_fixed_shell_identity_not_a_command() {
        assert!(valid_package_entry(r"shell:AppsFolder\Vendor.Product_ab12!App"));
        assert!(!valid_package_entry(r"shell:AppsFolder\Vendor.Product!App & calc.exe"));
        assert!(!valid_package_entry(r"shell:AppsFolder\..\other!App"));
        assert!(!valid_package_entry("https://example.com"));
        assert!(!valid_package_entry(r"shell:AppsFolder\Package!"));
    }

    #[test]
    fn empty_or_failed_probe_never_means_everything_was_uninstalled() {
        assert!(parse_probe("").is_err()); assert!(parse_probe("not json").is_err());
    }

    #[test]
    fn new_candidates_never_gain_profile_or_isolation_from_browser_files() {
        let tmp=tempfile::tempdir().unwrap(); let exe=tmp.path().join("Client.exe"); fs::write(&exe,b"x").unwrap();
        fs::write(tmp.path().join("resources.pak"),b"x").unwrap(); fs::create_dir(tmp.path().join("locales")).unwrap();
        let trace=ProgramTrace {name:"Unfamiliar client".into(),path:exe.to_string_lossy().into_owned(),executable:true,..Default::default()};
        let mut candidates=classifier::classify(&[trace],&[],&classifier::bundled_rules(),&BTreeMap::new());
        candidates[0].status="recognized".into();
        let apps=apps_for(&candidates,&HashSet::new(),&[]);
        assert_eq!(apps.len(),1); assert!(!apps[0].0.isolatable); assert!(apps[0].0.profile.is_none());
    }

    #[test]
    fn shortcut_paths_with_spaces_are_preserved_opaque_and_shared_entries_stay_distinct() {
        let host = r"C:\Program Files\Vendor\host.exe";
        let traces = vec![
            ProgramTrace {name:"Unknown Suite".into(),path:host.into(),entry_key:"A1".into(),
                launch:r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Entry one.lnk".into(),executable:true,..Default::default()},
            ProgramTrace {name:"Unknown Suite".into(),path:host.into(),entry_key:"B2".into(),
                launch:r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Entry two.lnk".into(),executable:true,..Default::default()},
        ];
        let store = DiscoveryStore {version:1,traces,..Default::default()};
        let got = classify_store(&store,&RuleSet::default());
        assert_eq!(got.len(),2); assert_ne!(got[0].id,got[1].id);
        assert!(got.iter().any(|c| c.launch.ends_with("Entry one.lnk")));
        assert!(got.iter().any(|c| c.launch.ends_with("Entry two.lnk")));
        assert!(got.iter().all(|c| c.launch.contains("Start Menu")));
    }

    #[test]
    fn human_decision_survives_storage_and_version_upgrade_but_not_another_installation() {
        let mut store=DiscoveryStore {version:1,traces:vec![ProgramTrace {
            name:"Brand New Client".into(),path:r"C:\Apps\NewClient\1.2.3\client.exe".into(),executable:true,..Default::default()
        }],..Default::default()};
        let rules=RuleSet::default();
        let first=classify_store(&store,&rules); assert_eq!(first[0].status,"pending");
        store.decisions.insert(first[0].id.clone(),"include".into());
        let encoded=serde_json::to_vec(&store).unwrap();
        let mut next:DiscoveryStore=serde_json::from_slice(&encoded).unwrap();
        next.traces[0].path=r"C:\Apps\NewClient\2.0.1\client.exe".into();
        assert_eq!(classify_store(&next,&rules)[0].status,"recognized");
        next.decisions.insert(first[0].id.clone(),"exclude".into());
        assert_eq!(classify_store(&next,&rules)[0].status,"excluded");
        next.decisions.clear(); assert_eq!(classify_store(&next,&rules)[0].status,"pending");
        next.traces[0].path=r"D:\Other\NewClient\2.0.1\client.exe".into();
        assert_ne!(classify_store(&next,&rules)[0].id,first[0].id);
    }

    #[test]
    fn decision_store_round_trip_and_atomic_replace_preserve_both_maps() {
        let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("state.json");
        let mut store=DiscoveryStore {version:1,..Default::default()}; store.decisions.insert("sample".into(),"include".into());
        write_json(&path,&store).unwrap(); store.decisions.insert("second".into(),"exclude".into()); write_json(&path,&store).unwrap();
        let read:DiscoveryStore=serde_json::from_slice(&fs::read(path).unwrap()).unwrap(); assert_eq!(read.decisions.len(),2);
    }
}
