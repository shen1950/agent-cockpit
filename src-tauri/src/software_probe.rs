//! 本机软件元数据。调用方可注入搜索根和目录提示，本层不判定 Agent、不写注册表或账号。
use crate::discover::norm;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
const MAX_TRACES: usize = 20000;
pub(crate) type DirectoryHints = BTreeMap<String, Vec<String>>;

pub(crate) fn local(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    if !path.is_absolute() {
        return false;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let root = [letter as u16, 58, 92, 0];
    // SAFETY: NUL 结尾的盘符根路径，调用期间数组始终有效。只接受本机固定盘或可移动盘。
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6)
}

pub(crate) fn is_link(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & 0x400 != 0)
        .unwrap_or(true)
}

// 仅跟随固定相对位置。不读取脚本正文、依赖、配置或登录档案。
fn manifest_summary(exe: &Path, budget: &mut usize) -> String {
    use std::io::Read;
    let Some(base) = exe.parent() else {
        return String::new();
    };
    let stem = exe.file_stem().unwrap_or_default().to_string_lossy();
    let cmd = exe
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("cmd"));
    if *budget == 0
        || !(cmd
            || exe
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("exe")))
    {
        return String::new();
    }
    let parts = if cmd {
        ["node_modules", stem.as_ref(), "package.json"]
    } else {
        ["resources", "app", "package.json"]
    };
    let mut path = base.to_owned();
    for part in parts {
        path.push(part);
        if is_link(&path) {
            return String::new();
        }
    }
    let Ok(file) = fs::File::open(&path) else {
        return String::new();
    };
    let limit = (*budget).min(256 * 1024);
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= limit as u64)
    {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.take(limit as u64).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    *budget -= bytes.len();
    let Ok(pkg) = serde_json::from_slice::<Value>(&bytes) else {
        return String::new();
    };
    if cmd {
        let target = pkg["bin"]
            .get(stem.as_ref())
            .and_then(Value::as_str)
            .or_else(|| {
                if pkg["name"].as_str() == Some(stem.as_ref()) {
                    pkg["bin"].as_str()
                } else {
                    None
                }
            });
        let Some(target) = target.filter(|s| !s.is_empty() && !s.contains(':')) else {
            return String::new();
        };
        let mut script = path.parent().unwrap().to_owned();
        for part in Path::new(target).components() {
            match part {
                std::path::Component::CurDir => continue,
                std::path::Component::Normal(name) => script.push(name),
                _ => return String::new(),
            }
            if is_link(&script) {
                return String::new();
            }
        }
        if !script.is_file() {
            return String::new();
        }
    } else if !["name", "productName"]
        .iter()
        .any(|k| pkg[*k].as_str().is_some_and(|v| norm(v) == norm(&stem)))
    {
        return String::new();
    }
    let mut fields = vec![pkg["description"].as_str().unwrap_or("")];
    fields.extend(
        pkg["keywords"]
            .as_array()
            .into_iter()
            .flatten()
            .take(16)
            .filter_map(Value::as_str),
    );
    fields
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect()
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct ProgramTrace {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub launch: String,
    #[serde(default)]
    pub entry_key: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub executable: bool,
    // 只保留发行清单中的公开说明和关键词，绝不保存整个配置、脚本、参数。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manifest: String,
}

// 一次受限只读探测。每条 JSON 都保留来源、产品元数据及原快捷方式入口。
// 参数只形成摘要作为身份键，绝不将原始命令行（可能包含令牌）持久化。
fn probe_script() -> &'static str {
    r#"[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference='SilentlyContinue'
$seen=@{}; $meta=@{}; $count=0
$localDrives=@([IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -in 'Fixed','Removable','Ram' } | ForEach-Object { $_.Name.Substring(0,2) })
function LocalPath($p) {
  $p=([string]$p).Trim().Trim('"')
  return $p -match '^[a-z]:[\\/]' -and $localDrives -contains $p.Substring(0,2)
}
function Emit($kind,$name,$path,$launch='',$entry='',$publisher='',$package='') {
  if (-not $name -or -not $path -or $script:count -ge 20000 -or -not (LocalPath $path)) { return }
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
  $dirs=@("$env:APPDATA\Microsoft\Windows\Start Menu\Programs","$env:ProgramData\Microsoft\Windows\Start Menu\Programs","$env:PUBLIC\Desktop",$env:COCKPIT_DESKTOP) | Select-Object -Unique
  foreach ($dir in $dirs) {
    if (-not (LocalPath $dir)) { continue }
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
$extra=$env:COCKPIT_SCAN_ROOTS | ConvertFrom-Json
$extra=@($extra)
$installRoots=@("$env:LOCALAPPDATA\Programs","$env:LOCALAPPDATA\LenovoSoftstore\Install","$env:SystemDrive\LenovoSoftstore\Install",$env:ProgramFiles,${env:ProgramFiles(x86)})+$extra
foreach ($dir in ($installRoots | Select-Object -Unique)) {
  if (-not (LocalPath $dir) -or -not [IO.Directory]::Exists($dir) -or ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) { continue }
  Get-ChildItem -LiteralPath $dir -Directory | Select-Object -First 500 | ForEach-Object { Emit 'directory' $_.Name $_.FullName }
  if ($extra -contains $dir) {
    Get-ChildItem -LiteralPath $dir -Directory | Where-Object { -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) } | Select-Object -First 120 | ForEach-Object {
      Get-ChildItem -LiteralPath $_.FullName -Filter '*.exe' -File | Where-Object { -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) } | Select-Object -First 12 | ForEach-Object { Emit 'portable' $_.BaseName $_.FullName }
    }
    Get-ChildItem -LiteralPath $dir -Filter '*.exe' -File | Select-Object -First 500 | ForEach-Object { Emit 'portable' $_.BaseName $_.FullName } }
}
Get-ChildItem -LiteralPath "$env:APPDATA\npm" -Filter '*.cmd' -File | Select-Object -First 1000 | ForEach-Object { Emit 'cli' $_.BaseName $_.FullName }
# 仅枚举用户 PATH 的启动脚本；不执行 Get-Command 命中的程序，也不遍历系统目录。
$paths = [Environment]::GetEnvironmentVariable('Path','User')+';'+$env:PATH
foreach ($dir in (($paths -split ';') | Select-Object -Unique | Select-Object -First 96)) {
  if (-not (LocalPath $dir)) {continue}
  if (-not $dir -or $dir -like "$env:WINDIR*" -or -not [IO.Directory]::Exists($dir)) { continue }
  Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Extension -in '.cmd','.bat','.exe' } | Select-Object -First 100 | ForEach-Object { Emit 'path' $_.BaseName $_.FullName }
}
Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.Path } | Select-Object -First 300 | ForEach-Object { Emit 'process' $_.ProcessName $_.Path }
Get-AppxPackage | Select-Object -First 500 | ForEach-Object {
  $pkg=$_; Emit 'package' $pkg.Name $pkg.InstallLocation '' '' $pkg.Publisher $pkg.PackageFamilyName
  try {
    if (-not (LocalPath $pkg.InstallLocation)) {continue}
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
        if tail.trim().parse::<i32>().is_ok() {
            s = head.trim().trim_matches('"').to_string();
        }
    }
    let p = PathBuf::from(s);
    if !local(&p) || !p.is_file() {
        return None;
    }
    let ext = p
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "exe" | "cmd" | "bat").then_some(p)
}

pub(crate) fn directory_exe(name: &str, raw: &str, hints: &DirectoryHints) -> Option<PathBuf> {
    let root = PathBuf::from(raw.trim().trim_matches('"'));
    if !local(&root) || !root.is_dir() || is_link(&root) {
        return None;
    }
    let mut stems = vec![norm(name)];
    if let Some(leaf) = root.file_name().and_then(|s| s.to_str()) {
        stems.push(norm(leaf));
    }
    for key in stems.clone() {
        if let Some(names) = hints.get(&key) {
            stems.extend_from_slice(names);
        }
    }
    let mut dirs = std::collections::VecDeque::from([(root, 0)]);
    let mut budget = 512;
    while let Some((dir, depth)) = dirs.pop_front() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if budget == 0 {
                return None;
            }
            budget -= 1;
            let p = entry.path();
            if is_link(&p) {
                continue;
            }
            if p.is_dir() {
                if depth < 2 {
                    dirs.push_back((p, depth + 1));
                }
            } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && p.file_stem()
                    .is_some_and(|s| stems.contains(&norm(&s.to_string_lossy())))
            {
                return Some(p);
            }
        }
    }
    None
}

pub(crate) fn parse_probe(
    text: &str,
    hints: &DirectoryHints,
) -> Result<(Vec<ProgramTrace>, String), String> {
    let mut traces = Vec::new();
    let mut warnings = Vec::new();
    let mut directories: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
    let mut directory_budget = 384usize;
    let mut manifests = BTreeMap::new();
    let mut manifest_budget = 4 * 1024 * 1024;
    for line in text
        .lines()
        .filter(|s| !s.trim().is_empty())
        .take(MAX_TRACES + 100)
    {
        let Ok(mut t) = serde_json::from_str::<ProgramTrace>(line.trim()) else {
            return Err("扫描结果不完整，已保留上次结果".into());
        };
        t.executable = false;
        if t.source == "error" {
            warnings.push(t.name);
            continue;
        }
        if t.name.is_empty() || t.path.is_empty() || t.name.len() > 1024 || t.path.len() > 32768 {
            continue;
        }
        // 无论是否像 AI 都保留；目录线索不伪装为可执行程序。
        let executable = trace_exe(&t.path).or_else(|| {
            if let Some(saved) = directories.get(&t.path) {
                return saved.clone();
            }
            if directory_budget == 0 || !local(Path::new(&t.path)) || !Path::new(&t.path).is_dir() {
                return None;
            }
            directory_budget -= 1;
            let found = directory_exe(&t.name, &t.path, hints);
            directories.insert(t.path.clone(), found.clone());
            found
        });
        if let Some(exe) = executable {
            t.path = exe.to_string_lossy().into_owned();
            t.executable = true;
        }
        if !t.launch.is_empty() && !valid_shortcut(&t.launch) && !valid_package_entry(&t.launch) {
            t.launch.clear();
            // 不得丢掉参数后把宿主 exe 当成等价入口自动执行。
            if !t.entry_key.is_empty() {
                t.executable = false;
            }
        }
        if t.executable {
            t.manifest = manifests
                .entry(t.path.to_ascii_lowercase())
                .or_insert_with(|| manifest_summary(Path::new(&t.path), &mut manifest_budget))
                .clone();
        }
        traces.push(t);
    }
    if traces.is_empty() {
        return Err("程序来源未返回可用记录，保留上次结果，不报告为全部卸载".into());
    }
    if traces.len() >= MAX_TRACES {
        warnings.push("程序数量达到扫描上限".into());
    }
    Ok((traces, warnings.join("；")))
}

pub(crate) fn desktop() -> Option<PathBuf> {
    let root = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let shell = root
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders")
        .ok()
        .and_then(|key| key.get_value::<String, _>("Desktop").ok())
        .map(PathBuf::from);
    shell
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop")))
        .filter(|p| local(p) && !is_link(p))
}

pub(crate) fn collect(
    roots: &[PathBuf],
    hints: &DirectoryHints,
) -> Result<(Vec<ProgramTrace>, String), String> {
    let mut c = std::process::Command::new("powershell");
    c.env("COCKPIT_DESKTOP", desktop().unwrap_or_default());
    c.env("COCKPIT_SCAN_ROOTS", json!(roots).to_string());
    // 脚本只有固定 ASCII 代码，中文来自系统返回值；不拼用户命令。
    c.args(["-NoProfile", "-NonInteractive", "-Command", probe_script()]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    use std::io::Read;
    c.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = c.spawn().map_err(|e| format!("程序盘点无法启动：{e}"))?;
    let stdout = child.stdout.take().ok_or("无法读取盘点结果")?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(32 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed().as_secs() < 45 => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err("程序盘点超时或被系统中止，保留上次结果".into());
            }
        }
    };
    let stdout = reader
        .join()
        .map_err(|_| "盘点结果读取中止")?
        .map_err(|e| e.to_string())?;
    if !status.success() || stdout.len() >= 32 * 1024 * 1024 {
        return Err("程序盘点未完整完成，保留上次结果".into());
    }
    parse_probe(&String::from_utf8_lossy(&stdout), hints)
}

pub(crate) fn valid_package_entry(raw: &str) -> bool {
    let Some(id) = raw.strip_prefix("shell:AppsFolder\\") else {
        return false;
    };
    id.len() <= 512
        && id.matches('!').count() == 1
        && id.split('!').all(|s| !s.is_empty())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '!'))
}

pub(crate) fn valid_shortcut(raw: &str) -> bool {
    let path = Path::new(raw);
    local(path)
        && path.is_file()
        && path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
}
