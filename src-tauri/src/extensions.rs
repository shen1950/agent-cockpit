//! 外部扩展（插件 / 技能 / MCP 服务器）的盘点、启停与卸载。
//!
//! 驾驶舱本来只认「本机装了哪些 AI 程序」，看不到这些程序**内部**装了哪些第三方扩展。
//! 这一层把各宿主的扩展目录与启用配置统一成一张表：
//!
//! | 宿主 | 插件 | 技能 | MCP |
//! |---|---|---|---|
//! | Antigravity | `~/.gemini/config/plugins/<名>/` + `plugin.json` | — | `~/.gemini/config/mcp_config.json` |
//! | Claude Code | `~/.claude/plugins/` | `~/.claude/skills/<名>/SKILL.md` | `~/.claude.json` 的 `mcpServers` |
//! | Codex CLI | `~/.codex/plugins/cache/<市场>/<名>/` | `~/.codex/skills/<名>/SKILL.md` | `~/.codex/config.toml` 的 `[mcp_servers.*]` |
//! | WorkBuddy | `installed_plugins.json` + `plugins/cache/<市场>/<名>/<版本>/` | `~/.workbuddy/skills/<名>/SKILL.md` | — |
//! | Cursor / Windsurf / Zed / Kiro | `~/.<宿主>/extensions/`（VS Code 扩展目录） | — | — |
//!
//! 两种启停机制：
//! * **配置开关**（Antigravity 插件 / WorkBuddy 插件 / Codex MCP）：改宿主自己的配置文件，
//!   写前留一份带时间戳的备份。可反复切换，不搬动任何文件。
//! * **目录移出**（技能 / VS Code 扩展 / 插件的「卸载」）：把目录移进驾驶舱的隔离区，
//!   可一键还原。删除是不可逆的，隔离区是唯一的删除前缓冲。
//!
//! 隔离区在 `~/.agent-cockpit/extension-quarantine/<时间戳>-<名>/`：
//! `MANIFEST.json` 记原路径与被动过的宿主配置，`content/` 放移出来的目录。

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::registry::AppDef;

const KIND_PLUGIN: &str = "plugin";
const KIND_CONNECTOR: &str = "connector";
const KIND_SKILL: &str = "skill";
const KIND_MCP: &str = "mcp";

/// 清单里各项之间的分隔符（名字里可能出现 `.` `@` 等，不能用它们当分隔）
pub const ID_SEP: char = '\u{1f}';

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn home() -> PathBuf {
    crate::registry::home()
}

fn quarantine_root() -> PathBuf {
    crate::registry::base_dir().join("extension-quarantine")
}

// ---------------------------------------------------------------- 数据模型

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExtItem {
    /// `<宿主>␟<类型>␟<名字>`，前端当主键用
    pub id: String,
    pub host: String,
    pub host_name: String,
    /// 宿主族：antigravity / claude / codex / workbuddy / vscode / common。
    /// 界面按这个把扩展挂到 Agent 页上——同一族的多个登记条目（如 antigravity
    /// 与 antigravity-ide）指向同一个安装，只扫一次但两边都要能看到。
    #[serde(default)]
    pub host_kind: String,
    /// 公共项：不属于任何单个 Agent（跨工具公共技能、未归属扩展）
    #[serde(default)]
    pub common: bool,
    /// plugin | connector | skill | mcp
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// 市场名 / 「本机技能」之类
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub enabled: bool,
    /// 已经进隔离区（停用或卸载）
    #[serde(default)]
    pub quarantined: bool,
    /// 宿主配置里有对应开关，可以只改配置不停用目录
    #[serde(default)]
    pub config_bound: bool,
    /// 界面上给不给「卸载」。MCP 里 Codex 那种只认 TOML 小节的没有实现删除，
    /// 给了按钮只会让人在运行时吃错误提示，不如直接不显示。
    #[serde(default)]
    pub removable: bool,
    #[serde(default)]
    pub install_time: i64,
    #[serde(default)]
    pub size_bytes: u64,
    /// 目录里带 .exe/.dll/.node 之类的可执行内容
    #[serde(default)]
    pub has_binaries: bool,
    /// 安装目录（配置型的是配置文件路径）
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub note: String,
}

impl ExtItem {
    fn new(app: &AppDef, kind: &str, name: &str) -> Self {
        ExtItem {
            id: make_id(&app.id, kind, name),
            host: app.id.clone(),
            host_name: app.name.clone(),
            host_kind: host_kind(&app.id).unwrap_or_default().to_string(),
            common: false,
            kind: kind.into(),
            name: name.into(),
            version: String::new(),
            source: String::new(),
            enabled: true,
            quarantined: false,
            config_bound: false,
            removable: true,
            install_time: 0,
            size_bytes: 0,
            has_binaries: false,
            path: String::new(),
            detail: String::new(),
            note: String::new(),
        }
    }
}

pub fn make_id(host: &str, kind: &str, name: &str) -> String {
    format!("{host}{ID_SEP}{kind}{ID_SEP}{name}")
}

/// 同一宿主里两个市场可以装同名插件：主键必须带市场，否则两行共用一个 ID，
/// 按钮点了只能报「没找到」。展示用的 name 保持原名不动。
fn scoped_id(host: &str, kind: &str, scope: &str, name: &str) -> String {
    if scope.is_empty() {
        make_id(host, kind, name)
    } else {
        make_id(host, kind, &format!("{scope}/{name}"))
    }
}

/// 公共项（跨工具共享技能、未归属扩展）：不挂在任何 Agent 名下，
/// 所以没有启停可言，界面上只给「打开目录」。
fn common_item(kind: &str, name: &str) -> ExtItem {
    ExtItem {
        id: make_id("common", kind, name),
        host: "common".into(),
        host_name: "公共".into(),
        host_kind: "common".into(),
        common: true,
        kind: kind.into(),
        name: name.into(),
        version: String::new(),
        source: "跨工具共享".into(),
        enabled: true,
        quarantined: false,
        config_bound: false,
        removable: false,
        install_time: 0,
        size_bytes: 0,
        has_binaries: false,
        path: String::new(),
        detail: String::new(),
        note: String::new(),
    }
}

/// 拆回三段；名字里理论上不会有 ID_SEP，但真出现时按最后一段切，保证可逆。
pub fn parse_id(id: &str) -> Option<(String, String, String)> {
    let mut it = id.rsplitn(3, ID_SEP);
    let name = it.next()?.to_string();
    let kind = it.next()?.to_string();
    let host = it.next()?.to_string();
    Some((host, kind, name))
}

// ---------------------------------------------------------------- 通用小工具

fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 同目录临时文件 + 原子改名。任何宿主配置文件都走这里，避免 `fs::write`
/// 先截断再写入、宿主恰好在读时拿到半截内容（JSON 坏掉等于客户端起不来）。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建目录 {}：{e}", parent.display()))?;
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("无法在 {} 建临时文件：{e}", parent.display()))?;
    {
        use std::io::Write;
        tmp.as_file_mut().write_all(bytes).map_err(|e| format!("写入临时文件失败：{e}"))?;
        tmp.flush().map_err(|e| format!("写入临时文件失败：{e}"))?;
        tmp.as_file().sync_all().map_err(|e| format!("落盘失败：{e}"))?;
    }
    tmp.persist(path)
        .map_err(|e| format!("覆盖 {} 失败，原文件未截断：{}", path.display(), e.error))?;
    Ok(())
}

/// 带时间戳备份；同一秒内连写两份时追加 -2、-3，不会互相覆盖。
fn backup_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let base = path.file_name().and_then(|s| s.to_str()).unwrap_or("config");
    let mut bak = path.with_file_name(format!("{base}.extbak-{stamp}"));
    let mut n = 1;
    while bak.exists() {
        bak = path.with_file_name(format!("{base}.extbak-{stamp}-{n}"));
        n += 1;
    }
    fs::copy(path, &bak).map_err(|e| format!("备份 {} 失败：{e}", path.display()))?;
    Ok(())
}

/// 先复制一份带时间戳的备份，再原子改写。
fn write_json_guarded(path: &Path, value: &Value) -> Result<(), String> {
    backup_file(path)?;
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| format!("序列化失败：{e}"))?;
    write_atomic(path, &bytes)
}

fn mtime_secs(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 目录体积（字节）。带文件数上限，避免在巨大的 node_modules 上卡住界面。
fn dir_size(path: &Path) -> (u64, bool) {
    let mut total = 0u64;
    let mut binaries = false;
    let mut files = 0usize;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if files > 4000 {
                return (total, binaries);
            }
            files += 1;
            let Ok(meta) = entry.metadata() else { continue };
            let p = entry.path();
            if meta.is_dir() {
                stack.push(p);
            } else {
                total += meta.len();
                if !binaries {
                    if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                        let e = ext.to_ascii_lowercase();
                        binaries = matches!(e.as_str(), "exe" | "dll" | "node" | "pyd" | "cmd" | "bat" | "ps1");
                    }
                }
            }
        }
    }
    (total, binaries)
}

/// 读 SKILL.md 的 frontmatter：`name:` 与 `description:`（描述截到 200 字）
fn read_skill_md(dir: &Path) -> (String, String) {
    let Ok(text) = fs::read_to_string(dir.join("SKILL.md")) else {
        return (String::new(), String::new());
    };
    let mut lines = text.lines();
    // 首行必须是单独的 `---`，否则这份 SKILL.md 没写 frontmatter
    if !lines.next().map(|l| l.trim() == "---").unwrap_or(false) {
        return (String::new(), String::new());
    }
    let mut name = String::new();
    let mut desc = String::new();
    for line in lines {
        let t = line.trim();
        if t == "---" {
            break;
        }
        if let Some(rest) = t.strip_prefix("name:") {
            name = rest.trim().to_string();
        } else if let Some(rest) = t.strip_prefix("description:") {
            desc = rest.trim().to_string();
        }
    }
    // description 在 YAML 里可能折行，这里只取首行，够界面显示
    desc = desc.chars().take(200).collect();
    (name, desc)
}

fn list_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

fn directory_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(format!("无法安全移动联接或符号链接：{}", path.display()));
        }
    }
    if meta.file_type().is_symlink() {
        return Err(format!("无法安全移动符号链接：{}", path.display()));
    }
    Ok(meta)
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if !directory_metadata(src)?.is_dir() || fs::symlink_metadata(dst).is_ok() {
        return Err("源必须是扩展目录，目标位置必须为空".into());
    }
    if let Err(err) = fs::rename(src, dst) {
        if err.kind() != std::io::ErrorKind::CrossesDevices { return Err(err.to_string()); }
        let parent = dst.parent().ok_or("目标缺少父目录")?;
        let staging = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let copy = staging.path().join("content");
        copy_recursive(src, &copy)?;
        fs::rename(&copy, dst).map_err(|e| e.to_string())?;
        fs::remove_dir_all(src).map_err(|e| format!("副本已完整保存在 {}，删除原目录失败：{e}", dst.display()))?;
    }
    Ok(())
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = directory_metadata(src)?;
    if meta.is_dir() {
        fs::create_dir(dst).map_err(|e| format!("无法创建 {}：{e}", dst.display()))?;
        for entry in fs::read_dir(src).map_err(|e| format!("无法读 {}：{e}", src.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        fs::copy(src, dst).map_err(|e| format!("复制 {} 失败：{e}", src.display()))?;
    }
    Ok(())
}

// ---------------------------------------------------------------- 隔离区

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct Manifest {
    id: String,
    host: String,
    host_name: String,
    #[serde(default)]
    host_kind: String,
    #[serde(default)]
    common: bool,
    kind: String,
    name: String,
    #[serde(default)]
    version: String,
    /// 移出来之前的原始目录（还原时放回这里）
    orig_path: String,
    quarantined_at: i64,
    /// disabled | uninstalled
    reason: String,
    /// 卸载时顺手从宿主配置里删掉的那一项，还原时要放回去
    #[serde(default)]
    config_path: String,
    #[serde(default)]
    config_key: Vec<String>,
    #[serde(default)]
    config_value: Value,
    #[serde(default)]
    config_only: bool,
    /// 同一个扩展可能登记在多份配置里（WorkBuddy：settings.json 的开关
    /// + installed_plugins.json 的安装登记），逐份记录、还原时一起放回去
    #[serde(default)]
    extra_configs: Vec<ConfigEdit>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct ConfigEdit {
    config_path: String,
    #[serde(default)]
    config_key: Vec<String>,
    #[serde(default)]
    config_value: Value,
}

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("MANIFEST.json")
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    let text = fs::read_to_string(manifest_path(dir)).ok()?;
    serde_json::from_str(&text).ok()
}

fn quarantine_dirs() -> Vec<PathBuf> {
    let root = quarantine_root();
    let mut out = list_subdirs(&root);
    out.sort_by_key(|p| std::cmp::Reverse(mtime_secs(p)));
    out
}

/// 把一个目录移进隔离区，返回隔离区目录
fn quarantine(src: &Path, m: &Manifest) -> Result<PathBuf, String> {
    let root = quarantine_root();
    fs::create_dir_all(&root).map_err(|e| format!("无法创建隔离区：{e}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let safe: String = m
        .name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    let mut dir = root.join(format!("{stamp}-{}", safe.trim_matches('_').to_string()));
    let mut n = 1;
    while dir.exists() {
        dir = root.join(format!("{stamp}-{n}-{safe}"));
        n += 1;
    }
    fs::create_dir(&dir).map_err(|e| format!("无法创建隔离目录：{e}"))?;
    let bytes = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
    write_atomic(&manifest_path(&dir), &bytes).map_err(|e| format!("写清单失败：{e}"))?;
    if !m.config_only {
        if let Err(e) = move_path(src, &dir.join("content")) {
            if !dir.join("content").exists() {
                fs::remove_file(manifest_path(&dir)).map_err(|e| e.to_string())?;
                fs::remove_dir(&dir).map_err(|e| e.to_string())?;
            }
            return Err(e);
        }
    }
    Ok(dir)
}

/// 把一条被删掉的配置项放回宿主文件；已有同名且内容不同就拒绝（人工处理），
/// 同名同值视为已经还原过。
fn restore_config_edit(path: &str, key: &[String], value: &Value) -> Result<(), String> {
    if path.is_empty() || key.is_empty() {
        return Ok(());
    }
    let cfg_path = PathBuf::from(path);
    let mut cfg = read_json(&cfg_path).filter(Value::is_object).ok_or("宿主配置无法读取，保留隔离副本")?;
    match key.iter().try_fold(&cfg, |v, k| v.get(k)) {
        Some(current) if current != value => return Err("宿主已有同名配置，保留隔离副本".into()),
        None => {
            insert_path(&mut cfg, key, value.clone());
            write_json_guarded(&cfg_path, &cfg)?;
        }
        _ => {}
    }
    Ok(())
}

/// 还原前只走这里：拒绝清单里指向用户主目录之外的配置（隔离区可被本机程序伪造，
/// 至少不让人借「还原」往任意 JSON 里插键）。
fn validate_manifest(m: &Manifest) -> Result<(), String> {
    let h = home();
    let mut paths: Vec<&str> = Vec::new();
    if !m.config_path.is_empty() {
        paths.push(&m.config_path);
    }
    for e in &m.extra_configs {
        if !e.config_path.is_empty() {
            paths.push(&e.config_path);
        }
    }
    for p in paths {
        if !Path::new(p).starts_with(&h) {
            return Err(format!("清单里的配置路径不在用户主目录下，拒绝写入：{p}"));
        }
    }
    Ok(())
}

fn restore_checked(manifest_dir: &Path) -> Result<PathBuf, String> {
    let m = read_manifest(manifest_dir).ok_or("隔离区清单读不出来")?;
    validate_manifest(&m)?;
    restore_dir(manifest_dir)
}

/// 从隔离区还原一条清单。返回还原后的目录。
fn restore_dir(manifest_dir: &Path) -> Result<PathBuf, String> {
    let m = read_manifest(manifest_dir).ok_or("隔离区清单读不出来")?;
    let content = manifest_dir.join("content");
    if !m.config_only && !content.exists() {
        return Err("隔离区里没有 content 目录，可能已被手动清理".into());
    }
    let orig = PathBuf::from(&m.orig_path);
    if let Some(parent) = orig.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建 {}：{e}", parent.display()))?;
    }
    if !m.config_only && fs::symlink_metadata(&orig).is_ok() {
        return Err(format!("原位置已经有同名目录：{}", orig.display()));
    }
    restore_config_edit(&m.config_path, &m.config_key, &m.config_value)?;
    for extra in &m.extra_configs {
        restore_config_edit(&extra.config_path, &extra.config_key, &extra.config_value)?;
    }
    if !m.config_only { move_path(&content, &orig)?; }
    // 目录和配置都已经还原：清单目录清不掉只说明残留一份记录，
    // 不把成功说成失败（扫描侧会跳过没有 content 的残留清单）
    let _ = fs::remove_dir_all(manifest_dir);
    Ok(orig)
}

fn insert_path(node: &mut Value, key: &[String], value: Value) {
    if key.is_empty() {
        return;
    }
    if !node.is_object() {
        *node = json!({});
    }
    let obj = match node.as_object_mut() {
        Some(o) => o,
        None => return,
    };
    if key.len() == 1 {
        obj.insert(key[0].clone(), value);
        return;
    }
    let child = obj.entry(key[0].clone()).or_insert_with(|| json!({}));
    if !child.is_object() {
        *child = json!({});
    }
    insert_path(child, &key[1..], value);
}

// ---------------------------------------------------------------- 宿主适配

fn gemini_config() -> PathBuf {
    home().join(".gemini").join("config")
}

/// Antigravity：插件目录 + `config.json` 的启用开关
fn scan_antigravity(app: &AppDef) -> Vec<ExtItem> {
    let mut out = Vec::new();
    let cfg_dir = gemini_config();
    let plugins_dir = cfg_dir.join("plugins");
    let cfg = read_json(&cfg_dir.join("config.json")).unwrap_or_else(|| json!({}));
    let switches = cfg.get("plugins").cloned().unwrap_or_else(|| json!({}));

    for dir in list_subdirs(&plugins_dir) {
        let dir_name = match dir.file_name().and_then(|s| s.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        // name 一律用目录名：它同时是宿主配置里的键，用它当主键才配得上「按名字找回来」
        let mut item = ExtItem::new(app, KIND_PLUGIN, &dir_name);
        let manifest = read_json(&dir.join("plugin.json")).unwrap_or_else(|| json!({}));
        item.detail = manifest["description"].as_str().unwrap_or("").to_string();
        item.version = manifest["version"].as_str().unwrap_or("").to_string();
        let entry = switches.get(&dir_name).cloned().unwrap_or(Value::Null);
        item.enabled = entry["enabled"].as_bool().unwrap_or(true);
        item.config_bound = true;
        if let Some(from) = entry.get("installedFrom") {
            item.source = from["marketplace"].as_str().unwrap_or("").to_string();
            if item.version.is_empty() {
                item.version = from["version"].as_str().unwrap_or("").to_string();
            }
        }
        if item.source.is_empty() {
            item.source = "本地".into();
        }
        item.install_time = mtime_secs(&dir);
        let (size, binaries) = dir_size(&dir);
        item.size_bytes = size;
        item.has_binaries = binaries;
        item.path = dir.to_string_lossy().into_owned();
        item.note = if item.enabled { String::new() } else { "配置开关已关闭".into() };
        out.push(item);
    }

    // MCP：`mcp_config.json` 优先看 mcpServers，没有就看顶层键
    let mcp_file = cfg_dir.join("mcp_config.json");
    if let Some(v) = read_json(&mcp_file) {
        let servers = v
            .get("mcpServers")
            .cloned()
            .filter(|s| s.is_object())
            .unwrap_or_else(|| v.clone());
        if let Some(obj) = servers.as_object() {
            for (name, conf) in obj {
                if !conf.is_object() {
                    continue;
                }
                let mut item = ExtItem::new(app, KIND_MCP, name);
                item.config_bound = true;
                item.enabled = conf["enabled"].as_bool().unwrap_or(true);
                item.detail = mcp_detail(conf);
                item.source = conf["type"].as_str().unwrap_or("本地").to_string();
                item.path = mcp_file.to_string_lossy().into_owned();
                out.push(item);
            }
        }
    }
    out
}

fn mcp_detail(conf: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(s) = conf["url"].as_str() {
        parts.push(s.to_string());
    }
    if let Some(s) = conf["command"].as_str() {
        let mut c = s.to_string();
        if let Some(args) = conf["args"].as_array() {
            let a: Vec<String> = args.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
            if !a.is_empty() {
                c.push(' ');
                c.push_str(&a.join(" "));
            }
        }
        parts.push(c);
    }
    parts.join(" · ")
}

/// Claude Code：技能（目录型）+ MCP（配置型）。插件目录本机为空，仍按通用布局扫。
fn scan_claude(app: &AppDef) -> Vec<ExtItem> {
    let mut out = Vec::new();
    let skills = home().join(".claude").join("skills");
    for dir in list_subdirs(&skills) {
        let Some(dir_name) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
        let mut item = ExtItem::new(app, KIND_SKILL, &dir_name);
        let (_fm_name, desc) = read_skill_md(&dir);
        item.detail = desc;
        item.source = "本机技能".into();
        item.install_time = mtime_secs(&dir);
        let (size, binaries) = dir_size(&dir);
        item.size_bytes = size;
        item.has_binaries = binaries;
        item.path = dir.to_string_lossy().into_owned();
        out.push(item);
    }

    let plugins_root = home().join(".claude").join("plugins");
    for market in list_subdirs(&plugins_root.join("cache")) {
        let market_name = market.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
        for dir in list_subdirs(&market) {
            let Some(name) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            let mut item = ExtItem::new(app, KIND_PLUGIN, &name);
            item.id = scoped_id(&app.id, KIND_PLUGIN, &market_name, &name);
            item.source = market_name.clone();
            let manifest = read_json(&dir.join("plugin.json")).unwrap_or_else(|| json!({}));
            item.detail = manifest["description"].as_str().unwrap_or("").to_string();
            item.version = manifest["version"].as_str().unwrap_or("").to_string();
            item.install_time = mtime_secs(&dir);
            let (size, binaries) = dir_size(&dir);
            item.size_bytes = size;
            item.has_binaries = binaries;
            item.path = dir.to_string_lossy().into_owned();
            item.note = "Claude Code 没有逐插件开关，停用需移出目录".into();
            out.push(item);
        }
    }

    let claude_json = home().join(".claude.json");
    if let Some(v) = read_json(&claude_json) {
        if let Some(obj) = v.get("mcpServers").and_then(Value::as_object) {
            for (name, conf) in obj {
                let mut item = ExtItem::new(app, KIND_MCP, name);
                item.config_bound = true;
                item.enabled = conf["enabled"].as_bool().unwrap_or(true);
                item.detail = mcp_detail(conf);
                item.path = claude_json.to_string_lossy().into_owned();
                out.push(item);
            }
        }
    }
    out
}

/// Codex CLI：技能（目录型）+ 插件缓存（目录型）+ MCP（TOML 配置型）
fn scan_codex(app: &AppDef) -> Vec<ExtItem> {
    let mut out = Vec::new();
    let skills = home().join(".codex").join("skills");
    for dir in list_subdirs(&skills) {
        let Some(dir_name) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
        let mut item = ExtItem::new(app, KIND_SKILL, &dir_name);
        let (_fm_name, desc) = read_skill_md(&dir);
        item.detail = desc;
        item.source = "本机技能".into();
        item.install_time = mtime_secs(&dir);
        let (size, binaries) = dir_size(&dir);
        item.size_bytes = size;
        item.has_binaries = binaries;
        item.path = dir.to_string_lossy().into_owned();
        out.push(item);
    }

    let cache = home().join(".codex").join("plugins").join("cache");
    for market in list_subdirs(&cache) {
        let market_name = market.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
        for dir in list_subdirs(&market) {
            let Some(name) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            let mut item = ExtItem::new(app, KIND_PLUGIN, &name);
            item.id = scoped_id(&app.id, KIND_PLUGIN, &market_name, &name);
            item.source = market_name.clone();
            item.install_time = mtime_secs(&dir);
            let (size, binaries) = dir_size(&dir);
            item.size_bytes = size;
            item.has_binaries = binaries;
            item.path = dir.to_string_lossy().into_owned();
            item.note = "停用需移出目录".into();
            out.push(item);
        }
    }

    let toml_path = home().join(".codex").join("config.toml");
    if let Ok(text) = fs::read_to_string(&toml_path) {
        for name in toml_mcp_names(&text) {
            let mut item = ExtItem::new(app, KIND_MCP, &name);
            item.config_bound = true;
            item.removable = false;   // TOML 小节删除没实现，只能开关
            item.enabled = !toml_mcp_disabled(&text, &name);
            item.source = "config.toml".into();
            item.path = toml_path.to_string_lossy().into_owned();
            out.push(item);
        }
    }
    out
}

/// `[mcp_servers.<名>]` 的小节名（跳过 `[mcp_servers]` 与 `[mcp_servers.x.env]` 这类子表）
fn toml_mcp_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if !t.starts_with('[') || !t.ends_with(']') {
            continue;
        }
        let inner = &t[1..t.len() - 1];
        if let Some(rest) = inner.strip_prefix("mcp_servers.") {
            if !rest.is_empty() && !rest.contains('.') {
                out.push(rest.to_string());
            }
        }
    }
    out
}

fn toml_mcp_disabled(text: &str, name: &str) -> bool {
    let header = format!("[mcp_servers.{name}]");
    let mut in_block = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_block = t == header;
            continue;
        }
        if in_block {
            let flag = t.split('=').next().unwrap_or("").trim();
            if flag == "enabled" {
                if let Some(v) = t.split('=').nth(1) {
                    return v.trim().eq_ignore_ascii_case("false");
                }
            }
        }
    }
    false
}

/// 改 `enabled`：关闭时确保小节里有 `enabled = false`；开启时把这行删掉。
fn toml_set_enabled(text: &str, name: &str, enable: bool) -> Result<String, String> {
    let header = format!("[mcp_servers.{name}]");
    let mut out: Vec<String> = Vec::new();
    let mut in_block = false;
    let mut seen = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_block = t == header;
            out.push(line.to_string());
            // 紧跟在小节标题后面插入，位置稳定、也便于人眼对照
            if in_block && !enable && !seen {
                out.push("enabled = false".to_string());
                seen = true;
            }
            continue;
        }
        let flag = t.split('=').next().unwrap_or("").trim();
        if in_block && flag == "enabled" && t.contains('=') {
            if enable {
                continue; // 去掉 false 标记 = 恢复启用
            }
            out.push("enabled = false".to_string());
            seen = true;
            continue;
        }
        out.push(line.to_string());
    }
    if in_block && !seen && !enable {
        out.push("enabled = false".to_string());
    }
    Ok(out.join("\n"))
}

/// WorkBuddy：插件（配置开关）+ 技能（目录型）
fn scan_workbuddy(app: &AppDef) -> Vec<ExtItem> {
    let mut out = Vec::new();
    let root = home().join(".workbuddy").join("plugins");
    let installed = read_json(&root.join("installed_plugins.json")).unwrap_or_else(|| json!({}));
    let settings = read_json(&home().join(".workbuddy").join("settings.json")).unwrap_or_else(|| json!({}));
    let enabled_map = settings.get("enabledPlugins").cloned().unwrap_or_else(|| json!({}));

    if let Some(plugins) = installed.get("plugins").and_then(Value::as_object) {
        for (id, entries) in plugins {
            let Some(list) = entries.as_array() else { continue };
            let Some(last) = list.last() else { continue };
            let install_path = last["installPath"].as_str().unwrap_or("");
            if install_path.is_empty() {
                continue;
            }
            let dir = PathBuf::from(install_path);
            if !dir.is_dir() {
                continue;
            }
            let short = id.split('@').next().unwrap_or(id);
            let market = id.split('@').nth(1).unwrap_or("").to_string();
            // workbuddy-connector-plugins-official 这个市场装的是**连接器**，
            // 和内置插件不是一类，界面上要分开摆
            let kind = if market == "workbuddy-connector-plugins-official" {
                KIND_CONNECTOR
            } else {
                KIND_PLUGIN
            };
            let mut item = ExtItem::new(app, kind, short);
            // 插件登记键本身就是「短名@市场」，直接拿来当 ID 的唯一后缀
            item.id = make_id(&app.id, kind, id);
            item.removable = fs::canonicalize(root.join("cache")).ok()
                .zip(fs::canonicalize(&dir).ok())
                .is_some_and(|(cache, path)| path != cache && path.starts_with(cache));
            item.source = market;
            item.version = last["version"].as_str().unwrap_or("").to_string();
            item.config_bound = true;
            // enabledPlugins 只记「被显式开/关过的」，没写到的就是默认启用——
            // 早先按 false 兜底，结果 44 个插件里大半被误报成「停用」。
            item.enabled = enabled_map.get(id).and_then(Value::as_bool).unwrap_or(true);
            item.install_time = last["installedAt"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp())
                .unwrap_or_else(|| mtime_secs(&dir));
            item.detail = read_json(&dir.join(".codebuddy-plugin").join("plugin.json"))
                .and_then(|v| v["description"].as_str().map(str::to_string))
                .unwrap_or_default();
            let (size, binaries) = dir_size(&dir);
            item.size_bytes = size;
            item.has_binaries = binaries;
            item.path = dir.to_string_lossy().into_owned();
            item.note = if item.enabled { String::new() } else { "配置开关已关闭".into() };
            out.push(item);
        }
    }

    let skills = home().join(".workbuddy").join("skills");
    for dir in list_subdirs(&skills) {
        let Some(dir_name) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
        let mut item = ExtItem::new(app, KIND_SKILL, &dir_name);
        let (_fm_name, desc) = read_skill_md(&dir);
        item.detail = desc;
        item.source = "本机技能".into();
        item.install_time = mtime_secs(&dir);
        let (size, binaries) = dir_size(&dir);
        item.size_bytes = size;
        item.has_binaries = binaries;
        item.path = dir.to_string_lossy().into_owned();
        out.push(item);
    }
    out
}

/// VS Code 一系的扩展目录：官方约定是 `~/.<宿主>/extensions`（VS Code 自身
/// 是 `~/.vscode/extensions`）。旧版实现写成 `~/.<宿主>.extensions`，两个都试，
/// 兼容早期版本可能已经选过的位置。
fn vscode_ext_dirs(app_id: &str) -> Vec<PathBuf> {
    vec![
        home().join(format!(".{app_id}")).join("extensions"),
        home().join(format!(".{app_id}.extensions")),
    ]
}

/// VS Code 一系的扩展目录（Cursor / Windsurf / Zed / Kiro）。
/// 本机没装这几个，属于按通用布局实现的适配器，未经真机验证。
fn scan_vscode(app: &AppDef) -> Vec<ExtItem> {
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for dir in vscode_ext_dirs(&app.id) {
        if !dir.is_dir() {
            continue;
        }
        for sub in list_subdirs(&dir) {
            let Some(name) = sub.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            if name.starts_with('.') {
                continue;
            }
            let path = sub.to_string_lossy().into_owned();
            if !seen.insert(path.clone()) {
                continue;
            }
            let mut item = ExtItem::new(app, KIND_PLUGIN, &name);
            item.source = "扩展市场".into();
            item.note = "停用需移出目录".into();
            item.install_time = mtime_secs(&sub);
            let (size, binaries) = dir_size(&sub);
            item.size_bytes = size;
            item.has_binaries = binaries;
            item.path = path;
            out.push(item);
        }
    }
    out
}

fn host_kind(app_id: &str) -> Option<&'static str> {
    match app_id {
        "antigravity" | "antigravity-ide" => Some("antigravity"),
        "claude" => Some("claude"),
        "codex" => Some("codex"),
        "workbuddy" | "workbuddy-intl" => Some("workbuddy"),
        "cursor" | "windsurf" | "zed" | "kiro" => Some("vscode"),
        _ => None,
    }
}

fn scan_host(app: &AppDef) -> Vec<ExtItem> {
    match host_kind(&app.id) {
        Some("antigravity") => scan_antigravity(app),
        Some("claude") => scan_claude(app),
        Some("codex") => scan_codex(app),
        Some("workbuddy") => scan_workbuddy(app),
        Some("vscode") => scan_vscode(app),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------- 扫描入口

/// 每个宿主族的「数据根」。同一个数据根只扫一次——`antigravity` 与
/// `antigravity-ide` 是同一个安装的两条登记，扫两遍会在界面上出现一模一样的重复行。
fn scan_key(app_id: &str) -> Option<PathBuf> {
    match host_kind(app_id)? {
        "antigravity" => Some(gemini_config()),
        "claude" => Some(home().join(".claude")),
        "codex" => Some(home().join(".codex")),
        "workbuddy" => Some(home().join(".workbuddy")),
        "vscode" => Some(home().join(format!(".{app_id}"))),
        _ => None,
    }
}

/// 宿主配置文件读不出来时不能静默当成「没有扩展」：列成告警让界面能说话。
fn config_warnings() -> Vec<String> {
    let mut out = Vec::new();
    {
        let mut check_json = |path: PathBuf, label: &str| {
            if path.exists() && read_json(&path).is_none() {
                out.push(format!("{label} 解析失败：{}", path.display()));
            }
        };
        check_json(gemini_config().join("config.json"), "Antigravity 设置");
        check_json(gemini_config().join("mcp_config.json"), "Antigravity MCP 配置");
        check_json(home().join(".claude.json"), "Claude 配置");
        check_json(
            home().join(".workbuddy").join("plugins").join("installed_plugins.json"),
            "WorkBuddy 插件登记",
        );
        check_json(home().join(".workbuddy").join("settings.json"), "WorkBuddy 设置");
    }
    let toml = home().join(".codex").join("config.toml");
    if toml.exists() && fs::read_to_string(&toml).is_err() {
        out.push(format!("Codex config.toml 读取失败：{}", toml.display()));
    }
    out
}

/// 扫描所有「已安装或数据目录还在」的宿主，外加跨工具公共技能与隔离区。
/// 没装的内置条目不扫，否则每次进页面都要等一遍无谓的目录探测。
/// 整个扫描有 4 秒预算：慢盘/巨大目录不至于让界面一直停在「正在扫描」。
fn scan_all() -> (Vec<ExtItem>, Vec<String>) {
    let started = std::time::Instant::now();
    let budget = std::time::Duration::from_secs(4);
    let mut warnings = config_warnings();
    let mut timed_out = false;
    let mut items: Vec<ExtItem> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for app in crate::registry::all_apps_raw() {
        if started.elapsed() > budget {
            timed_out = true;
            break;
        }
        let Some(key) = scan_key(&app.id) else { continue };
        if !seen.insert(key) {
            continue;
        }
        if crate::registry::resolve_exe(&app).is_none() && !host_data_present(&app.id) {
            continue;
        }
        items.extend(scan_host(&app));
    }
    if !timed_out {
        if started.elapsed() > budget {
            timed_out = true;
        } else {
            items.extend(scan_common_skills());
        }
    }
    // 隔离区必须列出来：否则超时跳过宿主时，被停用的东西连还原入口都没了
    items.extend(scan_quarantine());
    if timed_out {
        warnings.push("扫描超过 4 秒，剩余宿主本次跳过；结果可能不全，稍后可点「重新扫描」".into());
    }
    items.sort_by(|a, b| b.install_time.cmp(&a.install_time));
    (items, warnings)
}

/// 跨工具公共技能：`~/.agents/skills`（catalog 里写明驾驶舱与 agenthub/AgentFind 共用）。
/// 它们不属于任何一个 Agent，统一放在「公共」那一页。
fn scan_common_skills() -> Vec<ExtItem> {
    let mut out = Vec::new();
    let dir = home().join(".agents").join("skills");
    for d in list_subdirs(&dir) {
        let Some(name) = d.file_name().and_then(|s| s.to_str()).map(str::to_string) else { continue };
        let mut item = common_item(KIND_SKILL, &name);
        let (_fm_name, desc) = read_skill_md(&d);
        item.detail = desc;
        item.install_time = mtime_secs(&d);
        let (size, binaries) = dir_size(&d);
        item.size_bytes = size;
        item.has_binaries = binaries;
        item.path = d.to_string_lossy().into_owned();
        out.push(item);
    }
    out
}

/// 数据目录还在、但 exe 已经找不到的（比如 CLI 被卸了、配置还留着）也值得列出来
fn host_data_present(app_id: &str) -> bool {
    match host_kind(app_id) {
        Some("antigravity") => gemini_config().is_dir(),
        Some("claude") => home().join(".claude").is_dir(),
        Some("codex") => home().join(".codex").is_dir(),
        Some("workbuddy") => home().join(".workbuddy").is_dir(),
        Some("vscode") => vscode_ext_dirs(app_id).iter().any(|d| d.is_dir()),
        _ => false,
    }
}

/// 隔离区里的条目也列出来，否则「停用/卸载」之后东西就像凭空消失了
fn scan_quarantine() -> Vec<ExtItem> {
    let mut out = Vec::new();
    for dir in quarantine_dirs() {
        let Some(m) = read_manifest(&dir) else { continue };
        let content = dir.join("content");
        // 残留清单（还原后没清理掉）没有 content，不能当成一条可还原的扩展再列出来
        if !m.config_only && !content.exists() {
            continue;
        }
        let (size, binaries) = if content.is_dir() { dir_size(&content) } else { (0, false) };
        out.push(ExtItem {
            id: m.id.clone(),
            host: m.host.clone(),
            host_name: m.host_name.clone(),
            host_kind: m.host_kind.clone(),
            common: m.common,
            kind: m.kind.clone(),
            name: m.name.clone(),
            version: m.version.clone(),
            source: String::new(),
            enabled: false,
            quarantined: true,
            config_bound: !m.config_path.is_empty(),
            removable: false,
            install_time: m.quarantined_at,
            size_bytes: size,
            has_binaries: binaries,
            path: if m.config_only { dir.to_string_lossy().into_owned() } else { content.to_string_lossy().into_owned() },
            detail: String::new(),
            note: if m.reason == "uninstalled" { "已卸载（隔离区）".into() } else { "已停用（隔离区）".into() },
        });
    }
    out
}

// ---------------------------------------------------------------- 操作

fn find_live_id(id: &str) -> Option<ExtItem> {
    let (host, _kind, _name) = parse_id(id)?;
    let app = crate::registry::app_def(&host)?;
    let mut matches = scan_host(&app).into_iter().filter(|i| i.id == id);
    let item = matches.next()?;
    matches.next().is_none().then_some(item)
}

/// 公共技能不挂在任何宿主名下，单独按 ID 找（「打开」按钮要用）。
fn find_item(id: &str) -> Option<ExtItem> {
    if id.starts_with(&format!("common{ID_SEP}")) {
        scan_common_skills().into_iter().find(|i| i.id == id)
    } else {
        find_live_id(id)
    }
}

fn rollback_quarantine(dir: &Path) -> String {
    match restore_checked(dir) {
        Ok(_) => "已把目录和配置还原".into(),
        Err(e) => format!("自动还原也失败了（{e}），请到隔离区手工还原"),
    }
}

/// 启停。配置型的改配置；目录型的移出 / 还原。
pub fn toggle(id: &str, enable: bool) -> Result<String, String> {
    let (_, _, name) = parse_id(id).ok_or("扩展 ID 解析失败")?;
    if !enable {
        let item = find_live_id(id).ok_or("没找到这个扩展，可能已经卸载了")?;
        if item.config_bound {
            set_config_enabled(&item, false)?;
            Ok(format!("已停用 {}（改的是宿主配置，重启{}生效）", item.name, item.host_name))
        } else {
            let m = Manifest {
                id: item.id.clone(),
                host: item.host.clone(),
                host_name: item.host_name.clone(),
                host_kind: item.host_kind.clone(),
                common: item.common,
                kind: item.kind.clone(),
                name: item.name.clone(),
                version: item.version.clone(),
                orig_path: item.path.clone(),
                quarantined_at: now_secs(),
                reason: "disabled".into(),
                config_path: String::new(),
                config_key: Vec::new(),
                config_value: Value::Null,
                config_only: false,
                extra_configs: Vec::new(),
            };
            quarantine(&PathBuf::from(&item.path), &m)?;
            Ok(format!("已把 {} 移进隔离区，可随时还原", item.name))
        }
    } else {
        // 启用：优先看隔离区里有没有同 ID 的清单
        if let Some(dir) = find_quarantine(id) {
            restore_checked(&dir)?;
            return Ok(format!("已还原 {}", name));
        }
        let item = find_live_id(id).ok_or("没找到这个扩展")?;
        set_config_enabled(&item, true)?;
        Ok(format!("已启用 {}", item.name))
    }
}

pub fn uninstall(id: &str) -> Result<String, String> {
    parse_id(id).ok_or("扩展 ID 解析失败")?;
    let item = find_live_id(id).ok_or("没找到这个扩展，可能已经卸载了")?;
    if !item.removable {
        return Err("这类扩展只能停用，没有实现卸载".into());
    }
    let mut pending_config = None;
    let mut config_path = String::new();
    let mut config_key = Vec::new();
    let mut config_value = Value::Null;
    let mut extra_configs: Vec<ConfigEdit> = Vec::new();
    let mut pending_extras: Vec<(PathBuf, Value)> = Vec::new();

    if item.config_bound {
        let (path, key, value, cfg) = prepare_config_removal(&item)?;
        if !key.is_empty() {
            pending_config = Some((PathBuf::from(&path), cfg));
        }
        config_path = path;
        config_key = key;
        config_value = value;

        // WorkBuddy 除了开关，还在 installed_plugins.json 里登记了安装目录；
        // 不删这条，宿主会认为插件仍在，下次启动可能自己装回来。
        if item.host_kind == "workbuddy"
            && matches!(item.kind.as_str(), KIND_PLUGIN | KIND_CONNECTOR)
        {
            if let Some((path, key, value, cfg)) = prepare_workbuddy_registry_removal(&item)? {
                extra_configs.push(ConfigEdit {
                    config_path: path.to_string_lossy().into_owned(),
                    config_key: key,
                    config_value: value,
                });
                pending_extras.push((path, cfg));
            }
        }
    }
    let m = Manifest {
        id: item.id.clone(),
        host: item.host.clone(),
        host_name: item.host_name.clone(),
        host_kind: item.host_kind.clone(),
        common: item.common,
        kind: item.kind.clone(),
        name: item.name.clone(),
        version: item.version.clone(),
        orig_path: item.path.clone(),
        quarantined_at: now_secs(),
        reason: "uninstalled".into(),
        config_path,
        config_key,
        config_value,
        config_only: item.kind == KIND_MCP,
        extra_configs,
    };
    let qdir = quarantine(&PathBuf::from(&item.path), &m)?;
    if let Some((path, cfg)) = pending_config {
        if let Err(e) = write_json_guarded(&path, &cfg) {
            let rb = rollback_quarantine(&qdir);
            return Err(format!("写回宿主配置失败：{e}；{rb}"));
        }
    }
    for (path, cfg) in pending_extras {
        if let Err(e) = write_json_guarded(&path, &cfg) {
            let rb = rollback_quarantine(&qdir);
            return Err(format!("写回 WorkBuddy 插件登记失败：{e}；{rb}"));
        }
    }
    Ok(format!("已卸载 {}（原目录进隔离区，可还原）", item.name))
}

pub fn restore(id: &str) -> Result<String, String> {
    let dir = find_quarantine(id).ok_or("隔离区里没有这个扩展")?;
    let orig = restore_checked(&dir)?;
    Ok(format!("已还原到 {}", orig.display()))
}

/// 打开扩展所在目录；MCP 这类 path 是配置文件的，在资源管理器里定位该文件。
fn reveal(id: &str) -> Result<String, String> {
    let path = if let Some(item) = find_item(id) {
        PathBuf::from(item.path)
    } else if let Some(dir) = find_quarantine(id) {
        let m = read_manifest(&dir).ok_or("隔离区清单读不出来")?;
        if m.config_only || !dir.join("content").exists() {
            PathBuf::from(m.orig_path)
        } else {
            dir.join("content")
        }
    } else {
        return Err("没找到这个扩展".into());
    };
    if !path.exists() {
        return Err(format!("路径不存在，可能已被移动：{}", path.display()));
    }
    let mut command = std::process::Command::new("explorer");
    if path.is_dir() {
        command.arg(&path);
    } else {
        command.arg(format!("/select,{}", path.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.spawn().map_err(|e| format!("打开失败：{e}"))?;
    Ok(if path.is_dir() { "已打开所在文件夹".into() } else { "已在资源管理器中定位".into() })
}

fn find_quarantine(id: &str) -> Option<PathBuf> {
    quarantine_dirs()
        .into_iter()
        .find(|d| read_manifest(d).map(|m| m.id == id).unwrap_or(false))
}

/// 配置型扩展的启用/停用。改的是宿主自己的配置文件，写前备份。
fn set_config_enabled(item: &ExtItem, enable: bool) -> Result<(), String> {
    match (item.host_kind.as_str(), item.kind.as_str()) {
        ("antigravity", KIND_PLUGIN) => {
            let path = gemini_config().join("config.json");
            let mut cfg = if path.try_exists().map_err(|e| e.to_string())? {
                read_json(&path).filter(Value::is_object).ok_or("宿主设置无法解析，未修改文件")?
            } else { json!({}) };
            if let Some(obj) = cfg.get_mut("plugins").and_then(Value::as_object_mut) {
                match obj.get_mut(&item.name) {
                    Some(slot) if slot.is_object() => {
                        if let Some(o) = slot.as_object_mut() {
                            o.insert("enabled".into(), json!(enable));
                        }
                    }
                    _ => {
                        let mut o = serde_json::Map::new();
                        o.insert("enabled".into(), json!(enable));
                        obj.insert(item.name.clone(), Value::Object(o));
                    }
                }
            } else {
                let mut o = serde_json::Map::new();
                o.insert(item.name.clone(), json!({ "enabled": enable }));
                cfg["plugins"] = Value::Object(o);
            }
            write_json_guarded(&path, &cfg)
        }
        ("workbuddy", KIND_PLUGIN) | ("workbuddy", KIND_CONNECTOR) => {
            let path = home().join(".workbuddy").join("settings.json");
            let mut cfg = if path.try_exists().map_err(|e| e.to_string())? {
                read_json(&path).filter(Value::is_object).ok_or("宿主设置无法解析，未修改文件")?
            } else { json!({}) };
            let full = format!("{}@{}", item.name, item.source);
            if let Some(obj) = cfg.get_mut("enabledPlugins").and_then(Value::as_object_mut) {
                obj.insert(full, json!(enable));
            } else {
                cfg["enabledPlugins"] = json!({ full: enable });
            }
            write_json_guarded(&path, &cfg)
        }
        ("codex", KIND_MCP) => {
            let path = home().join(".codex").join("config.toml");
            let text = fs::read_to_string(&path).map_err(|e| format!("读取 config.toml 失败：{e}"))?;
            let updated = toml_set_enabled(&text, &item.name, enable)?;
            backup_file(&path)?;
            write_atomic(&path, updated.as_bytes()).map_err(|e| format!("写回 config.toml 失败：{e}"))
        }
        ("antigravity", KIND_MCP) | ("claude", KIND_MCP) => {
            let path = if item.host_kind == "antigravity" {
                gemini_config().join("mcp_config.json")
            } else {
                home().join(".claude.json")
            };
            let mut cfg = read_json(&path).ok_or("读不到 MCP 配置")?;
            // Antigravity 的 mcp_config.json 允许顶层直接放服务器；Claude 固定有 mcpServers
            let nested = item.host_kind != "antigravity" || cfg.get("mcpServers").is_some();
            if nested {
                if !cfg.is_object() {
                    cfg = json!({});
                }
                let obj = cfg.as_object_mut().unwrap();
                if !obj.get("mcpServers").map(Value::is_object).unwrap_or(false) {
                    obj.insert("mcpServers".into(), json!({}));
                }
                let servers = cfg["mcpServers"].as_object_mut().unwrap();
                match servers.get_mut(&item.name) {
                    Some(entry) if entry.is_object() => {
                        entry["enabled"] = json!(enable);
                    }
                    _ => {
                        servers.insert(item.name.clone(), json!({ "enabled": enable }));
                    }
                }
            } else if let Some(servers) = cfg.as_object_mut() {
                match servers.get_mut(&item.name) {
                    Some(entry) if entry.is_object() => {
                        entry["enabled"] = json!(enable);
                    }
                    _ => {
                        servers.insert(item.name.clone(), json!({ "enabled": enable }));
                    }
                }
            }
            write_json_guarded(&path, &cfg)
        }
        _ => Err(format!("{} 的 {} 不支持配置开关", item.host_name, item.kind)),
    }
}

/// 卸载时把宿主配置里那一项删掉，返回（配置文件、键路径、原值）供还原
fn prepare_config_removal(item: &ExtItem) -> Result<(String, Vec<String>, Value, Value), String> {
    match (item.host_kind.as_str(), item.kind.as_str()) {
        ("antigravity", KIND_PLUGIN) => {
            let path = gemini_config().join("config.json");
            let mut cfg = read_json(&path).ok_or("读不到 Antigravity 配置")?;
            let old = cfg
                .get_mut("plugins")
                .and_then(Value::as_object_mut)
                .and_then(|o| o.remove(&item.name))
                .unwrap_or(Value::Null);
            if old.is_null() { return Ok((String::new(), Vec::new(), old, cfg)); }
            Ok((path.to_string_lossy().into_owned(), vec!["plugins".into(), item.name.clone()], old, cfg))
        }
        ("workbuddy", KIND_PLUGIN) | ("workbuddy", KIND_CONNECTOR) => {
            let path = home().join(".workbuddy").join("settings.json");
            let mut cfg = read_json(&path).ok_or("读不到 WorkBuddy 设置")?;
            let full = format!("{}@{}", item.name, item.source);
            let old = cfg
                .get_mut("enabledPlugins")
                .and_then(Value::as_object_mut)
                .and_then(|o| o.remove(&full))
                .unwrap_or(Value::Null);
            if old.is_null() { return Ok((String::new(), Vec::new(), old, cfg)); }
            Ok((path.to_string_lossy().into_owned(), vec!["enabledPlugins".into(), full], old, cfg))
        }
        ("claude", KIND_MCP) => {
            let path = home().join(".claude.json");
            let mut cfg = read_json(&path).ok_or("读不到 Claude 配置")?;
            let old = cfg
                .get_mut("mcpServers")
                .and_then(Value::as_object_mut)
                .and_then(|o| o.remove(&item.name))
                .unwrap_or(Value::Null);
            if old.is_null() { return Ok((String::new(), Vec::new(), old, cfg)); }
            Ok((path.to_string_lossy().into_owned(), vec!["mcpServers".into(), item.name.clone()], old, cfg))
        }
        ("antigravity", KIND_MCP) => {
            let path = gemini_config().join("mcp_config.json");
            let mut cfg = read_json(&path).ok_or("读不到 MCP 配置")?;
            let nested = cfg.get("mcpServers").map(Value::is_object).unwrap_or(false);
            let (key, old) = if nested {
                let old = cfg["mcpServers"]
                    .as_object_mut()
                    .and_then(|o| o.remove(&item.name))
                    .unwrap_or(Value::Null);
                (vec!["mcpServers".into(), item.name.clone()], old)
            } else {
                let old = cfg
                    .as_object_mut()
                    .and_then(|o| o.remove(&item.name))
                    .unwrap_or(Value::Null);
                (vec![item.name.clone()], old)
            };
            if old.is_null() { return Ok((String::new(), Vec::new(), old, cfg)); }
            Ok((path.to_string_lossy().into_owned(), key, old, cfg))
        }
        _ => Err(format!("{} 的 {} 没有可删除的配置项", item.host_name, item.kind)),
    }
}

/// WorkBuddy 的安装登记（`~/.workbuddy/plugins/installed_plugins.json`）。
/// 返回（文件、键路径、原值、改后内容）；登记里本来没有这一条时返回 None。
fn prepare_workbuddy_registry_removal(
    item: &ExtItem,
) -> Result<Option<(PathBuf, Vec<String>, Value, Value)>, String> {
    let path = home().join(".workbuddy").join("plugins").join("installed_plugins.json");
    if !path.exists() {
        return Ok(None);
    }
    let mut cfg = read_json(&path).filter(Value::is_object).ok_or("读不到 WorkBuddy 插件登记")?;
    let full = format!("{}@{}", item.name, item.source);
    let old = cfg
        .get_mut("plugins")
        .and_then(Value::as_object_mut)
        .and_then(|o| o.remove(&full));
    match old {
        Some(old) => Ok(Some((path, vec!["plugins".into(), full], old, cfg))),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------- 命令

#[tauri::command]
pub async fn extensions_list() -> Result<Value, String> {
    let (items, warnings) = tauri::async_runtime::spawn_blocking(scan_all)
        .await
        .map_err(|e| e.to_string())?;
    let hosts: Vec<String> = {
        let mut v: Vec<String> = items.iter().map(|i| i.host_name.clone()).collect();
        v.sort();
        v.dedup();
        v
    };
    // 新增宿主只要在 host_kind 登记一次，前端不用再维护一份映射
    let host_kinds: serde_json::Map<String, Value> = crate::registry::all_apps_raw()
        .iter()
        .filter_map(|a| host_kind(&a.id).map(|k| (a.id.clone(), json!(k))))
        .collect();
    Ok(json!({
        "ok": true,
        "items": items,
        "hosts": hosts,
        "hostKinds": host_kinds,
        "warnings": warnings,
        "scannedAt": now_secs(),
    }))
}

#[tauri::command]
pub async fn extensions_action(payload: Value) -> Result<Value, String> {
    let action = payload["action"].as_str().unwrap_or("").to_string();
    let id = payload["id"].as_str().unwrap_or("").to_string();
    let enable = payload["enable"].as_bool().unwrap_or(true);
    if id.is_empty() {
        return Ok(json!({ "ok": false, "msg": "缺少扩展 ID" }));
    }
    let result = tauri::async_runtime::spawn_blocking(move || {
        static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        // 一次 panic 毒化锁不该让整个会话的扩展操作永久失败
        let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        match action.as_str() {
        "toggle" => toggle(&id, enable),
        "uninstall" => uninstall(&id),
        "restore" => restore(&id),
        "reveal" => reveal(&id),
        // 更新按钮在界面上是置灰的；接口保留，等各家的版本源定下来再实现
        "update" => Err("更新功能还没实现：要先确定这个宿主从哪里查新版本".into()),
        _ => Err("未知操作".into()),
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    match result {
        Ok(msg) => Ok(json!({ "ok": true, "msg": msg })),
        Err(msg) => Ok(json!({ "ok": false, "msg": msg })),
    }
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_restore_preserves_siblings_and_rejects_replaced_entry() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("archive");
        fs::create_dir(&dir).unwrap();
        let cfg = temp.path().join("config.json");
        let manifest = json!({"id":"test","host":"claude","host_name":"Claude","kind":"mcp",
            "name":"a","orig_path":cfg,"quarantined_at":0,"reason":"uninstalled",
            "config_path":cfg,"config_key":["mcpServers","a"],"config_value":{"command":"old"},
            "config_only":true});
        fs::write(manifest_path(&dir), manifest.to_string()).unwrap();
        fs::write(&cfg, r#"{"mcpServers":{"a":{"command":"new"},"b":{}}}"#).unwrap();
        assert!(restore_dir(&dir).is_err());
        assert_eq!(read_json(&cfg).unwrap()["mcpServers"]["a"]["command"], "new");
        fs::write(&cfg, r#"{"mcpServers":{"b":{}}}"#).unwrap();
        restore_dir(&dir).unwrap();
        assert_eq!(read_json(&cfg).unwrap(), json!({"mcpServers":{"a":{"command":"old"},"b":{}}}));
    }

    #[test]
    fn id_roundtrips_through_names_with_dots_and_at() {
        let id = make_id("workbuddy", KIND_PLUGIN, "tencent-docs@workbuddy-builtin");
        let (h, k, n) = parse_id(&id).expect("要能拆开");
        assert_eq!((h.as_str(), k.as_str(), n.as_str()), ("workbuddy", KIND_PLUGIN, "tencent-docs@workbuddy-builtin"));
    }

    #[test]
    fn id_is_stable_regardless_of_kind_order() {
        assert_eq!(make_id("a", KIND_SKILL, "x"), make_id("a", KIND_SKILL, "x"));
        assert_ne!(make_id("a", KIND_SKILL, "x"), make_id("a", KIND_PLUGIN, "x"));
    }

    #[test]
    fn toml_names_skip_the_bare_table_and_subtables() {
        let text = "[mcp_servers]\n[mcp_servers.alpha]\ncommand = \"x\"\n[mcp_servers.alpha.env]\nA = \"1\"\n[mcp_servers.beta]\n";
        let mut names = toml_mcp_names(text);
        names.sort();
        assert_eq!(names, vec!["alpha".to_string(), "beta".to_string()]);
    }

    #[test]
    fn toml_disabled_reads_the_flag_inside_its_own_block_only() {
        let text = "[mcp_servers.a]\nenabled = false\n[mcp_servers.b]\ncommand = \"y\"\n";
        assert!(toml_mcp_disabled(text, "a"));
        assert!(!toml_mcp_disabled(text, "b"), "b 小节没有 enabled 字段，不能因为别的小节有就判成停用");
    }

    #[test]
    fn toml_disable_inserts_when_missing_and_removes_when_enabling() {
        let text = "[mcp_servers.a]\ncommand = \"x\"\n[mcp_servers.b]\ncommand = \"y\"\n";
        let off = toml_set_enabled(text, "a", false).unwrap();
        assert!(toml_mcp_disabled(&off, "a"));
        assert!(off.contains("[mcp_servers.a]\nenabled = false"));

        let already = "[mcp_servers.a]\nenabled = false\n";
        let on = toml_set_enabled(already, "a", true).unwrap();
        assert!(!toml_mcp_disabled(&on, "a"));
        assert!(!on.contains("enabled = false"), "启用后不能还留着 false 标记");
    }

    #[test]
    fn toml_flag_must_not_match_a_longer_key() {
        let text = "[mcp_servers.a]\nenabled_by_default = true\n";
        assert!(!toml_mcp_disabled(text, "a"));
        let out = toml_set_enabled(text, "a", false).unwrap();
        assert!(out.contains("enabled_by_default = true"), "别的键不能被改掉");
        assert!(out.contains("\nenabled = false"));
    }

    #[test]
    fn toml_edit_does_not_touch_other_blocks() {
        let text = "[mcp_servers.a]\ncommand = \"x\"\n[mcp_servers.b]\ncommand = \"y\"\n";
        let out = toml_set_enabled(text, "a", false).unwrap();
        assert!(out.contains("[mcp_servers.b]\ncommand = \"y\""));
        let out = toml_set_enabled(text, "a", true).unwrap();
        assert_eq!(out, text.trim_end(), "本来就是启用状态时不该改动词序外的任何东西");
    }

    #[test]
    fn skill_frontmatter_is_read_from_the_first_block() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("SKILL.md"),
            "---\nname: demo\ndescription: 一句话说明\n---\n\n# Demo\n",
        )
        .unwrap();
        let (name, desc) = read_skill_md(dir.path());
        assert_eq!(name, "demo");
        assert_eq!(desc, "一句话说明");
    }

    #[test]
    fn missing_skill_md_yields_empty_fields_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let (name, desc) = read_skill_md(dir.path());
        assert!(name.is_empty() && desc.is_empty());
    }

    #[test]
    fn same_installation_is_scanned_once() {
        // antigravity 与 antigravity-ide 是同一个安装的两条登记，
        // 数据根相同 → 只扫一次，否则界面上一模一样的两行
        assert_eq!(scan_key("antigravity"), scan_key("antigravity-ide"));
        assert_ne!(scan_key("antigravity"), scan_key("claude"));
        assert_eq!(host_kind("antigravity-ide"), Some("antigravity"));
        assert_eq!(host_kind("qoder"), None, "没适配的宿主不要硬塞一个族");
    }

    #[test]
    fn common_items_belong_to_no_agent_and_have_no_switch() {
        let it = common_item(KIND_SKILL, "agent-sync");
        assert!(it.common);
        assert_eq!(it.host_kind, "common");
        assert_eq!(it.host, "common");
        assert!(!it.config_bound, "公共项没有宿主配置可改");
        assert!(!it.removable);
    }

    #[test]
    fn insert_path_builds_nested_objects() {
        let mut v = json!({});
        insert_path(&mut v, &["plugins".into(), "p".into()], json!({ "enabled": false }));
        assert_eq!(v["plugins"]["p"]["enabled"], json!(false));
    }

    #[test]
    fn vscode_dirs_use_the_documented_dot_dir_layout() {
        let dirs = vscode_ext_dirs("cursor");
        assert_eq!(dirs[0], home().join(".cursor").join("extensions"));
        assert_eq!(dirs[1], home().join(".cursor.extensions"), "旧路径继续兜底");
    }

    #[test]
    fn market_scoped_ids_do_not_collide() {
        let a = scoped_id("claude", KIND_PLUGIN, "m1", "same");
        let b = scoped_id("claude", KIND_PLUGIN, "m2", "same");
        assert_ne!(a, b, "不同市场的同名插件必须能分开操作");
        assert_eq!(scoped_id("claude", KIND_PLUGIN, "", "same"), make_id("claude", KIND_PLUGIN, "same"));
    }

    #[test]
    fn atomic_write_replaces_content_and_leaves_no_temp() {
        let temp = tempfile::tempdir().unwrap();
        let f = temp.path().join("x.json");
        fs::write(&f, "old").unwrap();
        write_atomic(&f, b"new").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "new");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1, "不该留下临时文件");
    }

    #[test]
    fn atomic_write_failure_keeps_the_target_intact() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        assert!(write_atomic(&target, b"x").is_err());
        assert!(target.is_dir(), "失败时原目标不能被破坏");
    }

    #[test]
    fn backups_in_the_same_second_do_not_overwrite_each_other() {
        let temp = tempfile::tempdir().unwrap();
        let f = temp.path().join("settings.json");
        fs::write(&f, "one").unwrap();
        backup_file(&f).unwrap();
        fs::write(&f, "two").unwrap();
        backup_file(&f).unwrap();
        let baks = fs::read_dir(temp.path()).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".extbak-"))
            .count();
        assert_eq!(baks, 2);
    }

    #[test]
    fn restore_puts_back_extra_config_entries() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("q");
        fs::create_dir(&dir).unwrap();
        let main_cfg = temp.path().join("settings.json");
        fs::write(&main_cfg, r#"{"enabledPlugins":{}}"#).unwrap();
        let reg = temp.path().join("installed_plugins.json");
        fs::write(&reg, r#"{"plugins":{}}"#).unwrap();
        let manifest = json!({
            "id":"x","host":"workbuddy","host_name":"WorkBuddy","kind":"plugin","name":"p",
            "orig_path": temp.path().join("gone"), "quarantined_at":0, "reason":"uninstalled",
            "config_path": main_cfg, "config_key": ["enabledPlugins","p@m"], "config_value": false,
            "config_only": true,
            "extra_configs": [{"config_path": reg, "config_key": ["plugins","p@m"], "config_value": [{"version":"1"}]}]
        });
        fs::write(manifest_path(&dir), manifest.to_string()).unwrap();
        restore_dir(&dir).unwrap();
        assert_eq!(read_json(&main_cfg).unwrap()["enabledPlugins"]["p@m"], json!(false));
        assert_eq!(read_json(&reg).unwrap()["plugins"]["p@m"], json!([{"version":"1"}]));
    }

    #[test]
    fn manifest_with_foreign_config_path_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("q");
        fs::create_dir(&dir).unwrap();
        let outside = if cfg!(windows) {
            std::path::PathBuf::from("C:\\Windows\\system.ini")
        } else {
            std::path::PathBuf::from("/etc/hosts")
        };
        let manifest = json!({"id":"x","host":"claude","host_name":"Claude","kind":"mcp","name":"a",
            "orig_path": outside, "quarantined_at":0, "reason":"uninstalled",
            "config_path": outside, "config_key":["mcpServers","a"], "config_value": {},
            "config_only": true});
        fs::write(manifest_path(&dir), manifest.to_string()).unwrap();
        assert!(restore_checked(&dir).is_err(), "不能借还原往主目录外写配置");
    }
}
