// 程序盘点与 AI 分类分离：先保留线索，再由可解释的本地规则/人工决定收录。
// 不启动候选、不读取登录态、不上传软件清单；陌生程序须由用途说明和安装入口相互印证才能自动收录。
#[path = "discovery_classifier.rs"]
pub(crate) mod classifier;

use crate::discover::norm;
use crate::registry::{self as reg, AppDef};
use classifier::{Candidate, KnownProduct, ProgramTrace, RuleSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(test)]
#[path = "adaptive_audit.rs"]
mod adaptive_audit;

static DISCOVERY_IO: Mutex<()> = Mutex::new(());

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct DiscoveryStore {
    version: u32,
    scanned_at: String,
    traces: Vec<ProgramTrace>,
    decisions: BTreeMap<String, String>,
    aliases: BTreeMap<String, String>,
    launchers: BTreeMap<String, String>,
    launcher_keys: BTreeMap<String, String>,
    probe_error: String,
    // 旧 inventory.json 按线索计数，含目录、图标及宿主，不能当作产品历史。
    // 保留原文件供旧版回退。新基准与最近一次成功报告同文件原子替换。
    products: Option<Products>,
    report: Option<ScanReport>,
}

type Products = BTreeMap<String, Product>;

#[derive(Clone, Serialize, Deserialize)]
struct Product {
    id: String,
    name: String,
    path: String,
    hidden: bool,
    #[serde(default)]
    extension_verified: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct ScanReport {
    first_run: bool,
    added: Vec<Product>,
    missing: Vec<Product>,
    #[serde(default)]
    reclassified: Vec<Product>,
    changed: Vec<Product>,
    repaired: Vec<Product>,
}

// 历史手工条目可以是任意文件，不能仅凭路径仍在就推断为 Agent。
impl Product {
    fn is_tool(&self) -> bool {
        let exe = Path::new(&self.path).file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        matches!(exe.as_str(), "magpie.exe" | "cockpit-tools.exe" | "agentcockpit.exe" | "agent-cockpit.exe")
            || exe.starts_with("magpie-windows-")
    }

    fn is_agent(&self) -> bool {
        !self.is_tool() && (self.id != "github-copilot" || self.extension_verified)
            && !classifier::maintenance_entry(&self.name, &self.path)
    }
}

fn compare(previous: Option<&Products>, current: &Products, repaired: &HashSet<String>) -> ScanReport {
    let mut report = ScanReport { first_run: previous.is_none(), ..Default::default() };
    for (id, product) in current {
        if !product.is_agent() { continue; }
        if repaired.contains(id) {
            report.repaired.push(product.clone());
        } else if let Some(before) = previous {
            match before.get(id).filter(|p| p.is_agent()) {
                None => report.added.push(product.clone()),
                Some(old) if crate::discover::norm_path(&old.path) != crate::discover::norm_path(&product.path)
                    => report.changed.push(product.clone()),
                _ => {}
            }
        }
    }
    if let Some(before) = previous {
        for (id, old) in before {
            if !old.is_agent() || current.get(id).is_some_and(Product::is_agent) { continue; }
            // 同名入口发生替换时显示为一次变化，不把它推断为安装/卸载。
            // 保持两份真实安装的独立 id，不转移人工选择、账号或启动入口。
            if let Some(index) = report.added.iter().position(|p| norm(&p.name) == norm(&old.name)) {
                report.changed.push(report.added.remove(index));
            } else {
                report.missing.push(old.clone());
            }
        }
    }
    report
}

// 软件改名不改变登记 ID、适配、账号目录、快捷方式或匹配依据。
// 专用程序的无参数快捷方式和安装记录一致时更新展示名，不改启动入口。
fn installed_label(store: &DiscoveryStore, id: &str, exe: &Path) -> Option<String> {
    let matches = |t: &&ProgramTrace| t.executable
        && crate::procs::profile_windows::same_path(Path::new(&t.path), exe);
    let launch = if let Some(bound) = store.launchers.get(id) {
        bound
    } else {
        let mut links = store.traces.iter().filter(matches).filter(|t| t.source == "shortcut");
        let only = links.next()?;
        if links.any(|t| !t.launch.eq_ignore_ascii_case(&only.launch)) { return None; }
        &only.launch
    };
    if id.starts_with("custom-") || id.starts_with("auto-") || !valid_shortcut(launch)
        || classifier::generic_exe(&exe.to_string_lossy())
        || store.launcher_keys.get(id).is_some_and(|k| !k.is_empty()) {
        return None;
    }
    let label = Path::new(launch).file_stem()?.to_str()?.trim();
    if label.is_empty() || label.chars().count() > 64 || label.chars().any(char::is_control)
        || classifier::maintenance_entry(label, &exe.to_string_lossy()) {
        return None;
    }
    let link = store.traces.iter().filter(matches).find(|t| t.source == "shortcut"
        && t.launch.eq_ignore_ascii_case(launch) && t.name.trim() == label
        && t.entry_key.is_empty() && !t.publisher.trim().is_empty())?;
    let mut confirmed = false;
    for t in store.traces.iter().filter(matches) {
        if !t.entry_key.is_empty() { return None; }
        if t.source == "registry" || t.source == "shortcut" {
            if !t.publisher.eq_ignore_ascii_case(&link.publisher)
                || classifier::strip_version(&t.name) != label { return None; }
            confirmed |= t.source == "registry";
        }
    }
    confirmed.then(|| label.to_owned())
}

pub(crate) fn refresh_labels(apps: &mut [AppDef]) {
    // Only read the cached inventory after product resolution and deduplication.
    with_cached_store(false, |store| {
        for app in apps.iter_mut().filter(|a| !a.discovered && !a.id.starts_with("custom-")) {
            if let Some(name) = reg::resolve_exe(app)
                .and_then(|exe| installed_label(store, &app.id, &exe)) {
                app.name = name;
            }
        }
        true
    });
}

// 与侧栏共用解析和去重逻辑。已隐藏的产品仍计入，但标明其状态。
fn installed_products(store: &DiscoveryStore) -> Products {
    let hidden = reg::hidden();
    reg::all_apps_raw().into_iter().filter_map(|app| {
        let path = reg::resolve_exe(&app)?;
        if classifier::maintenance_entry(&app.name, &path.to_string_lossy()) { return None; }
        if store.launchers.get(&app.id).is_some_and(|entry|
            !valid_package_entry(entry) && !valid_shortcut(entry)) { return None; }
        let product = Product { hidden: hidden.contains(&app.id), id: app.id.clone(),
            extension_verified: app.id == "github-copilot" && reg::has_copilot(&path),
            name: installed_label(store, &app.id, &path).unwrap_or(app.name), path: path.to_string_lossy().into_owned() };
        Some((app.id, product))
    }).collect()
}

// 文件仍然存在、但用途判断有变化时，说明重新分类的原因，避免误报为程序消失。
fn separate_reclassified(report: &mut ScanReport, candidates: &[Candidate]) {
    let present: HashSet<_> = candidates.iter().filter(|c| c.executable && c.status != "recognized")
        .map(|c| c.id.as_str()).collect();
    let (changed, missing) = std::mem::take(&mut report.missing).into_iter()
        .partition(|p| present.contains(p.id.as_str()));
    report.reclassified = changed;
    report.missing = missing;
}

fn state_file() -> PathBuf { reg::base_dir().join("discovery-state.json") }
fn rules_file() -> PathBuf { reg::base_dir().join("discovery-rules.json") }

pub(crate) use crate::software_probe::{trace_exe, valid_package_entry};
use crate::software_probe::{self, valid_shortcut};

fn directory_hints() -> software_probe::DirectoryHints {
    let mut hints = software_probe::DirectoryHints::new();
    for app in reg::apps() {
        let filename = reg::exe_name(&app);
        let Some(stem) = Path::new(&filename).file_stem().and_then(|s| s.to_str()) else { continue };
        for key in [&app.name, &app.id] { hints.entry(norm(key)).or_default().push(norm(stem)); }
    }
    hints
}
fn probe() -> Result<(Vec<ProgramTrace>, String), String> {
    software_probe::collect(&crate::discover::ai_install_roots(), &directory_hints())
}
#[cfg(test)]
fn parse_probe(text: &str) -> Result<(Vec<ProgramTrace>, String), String> {
    software_probe::parse_probe(text,&directory_hints())
}
#[cfg(test)]
fn directory_exe(name: &str, raw: &str) -> Option<PathBuf> {
    software_probe::directory_exe(name,raw,&directory_hints())
}

fn discard_wrong_hosts(store: &mut DiscoveryStore) {
    for id in ["codex-desktop", "workbuddy"] {
        let Some(entry) = store.launchers.get(id) else { continue };
        let wrong_package = id == "workbuddy" && entry.to_ascii_lowercase()
            .starts_with(r"shell:appsfolder\workbuddysharetarget_");
        let wrong_target = store.traces.iter().any(|t|
            t.launch.eq_ignore_ascii_case(entry) && reg::wrong_host(id, Path::new(&t.path)));
        if wrong_package || wrong_target {
            store.launchers.remove(id);
            store.launcher_keys.remove(id);
        }
    }
}

fn migrate_legacy(store:&mut DiscoveryStore, prior:&HashSet<String>) {
    if prior.is_empty() && store.decisions.is_empty() {return;}
    for (new, old_ids) in store.traces.iter().filter_map(classifier::legacy_binding) {
        if store.decisions.contains_key(&new) {continue;}
        for old in old_ids {
            if store.decisions.get(&old).is_some_and(|s| s=="exclude") {
                store.aliases.insert(new.clone(),old);
            } else if prior.contains(&old) || store.decisions.contains_key(&old) {
                store.aliases.entry(new.clone()).or_insert(old);
            }
        }
    }
}

fn read_store() -> Result<DiscoveryStore, String> {
    let path = state_file();
    if !path.exists() { return Ok(DiscoveryStore { version: 1, ..Default::default() }); }
    let bytes = fs::read(&path).map_err(|e| format!("发现记录读取失败：{e}"))?;
    let mut store: DiscoveryStore = serde_json::from_slice(&bytes).map_err(|_| "发现记录格式损坏，未覆盖原文件".to_string())?;
    if store.version != 1 { return Err("发现记录版本不支持，未覆盖原文件".into()); }
    discard_wrong_hosts(&mut store);
    let prior:HashSet<_> = reg::discovered_seen().into_iter().map(|a| a.id).collect();
    migrate_legacy(&mut store,&prior);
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
    for trace in &mut metadata {
        trace.launch.clear();
        if !trace.executable { continue; }
        let path = Path::new(&trace.path);
        if path.file_name().is_some_and(|s| s.eq_ignore_ascii_case("Code.exe"))
            && trace.entry_key.is_empty()
            && matches!(trace.source.as_str(), "registry" | "shortcut")
            && matches!(trace.name.as_str(), "Visual Studio Code" | "Microsoft Visual Studio Code (User)" | "Microsoft Visual Studio Code")
            && trace.publisher.eq_ignore_ascii_case("Microsoft Corporation") && reg::has_copilot(path) {
            trace.name = "GitHub Copilot".into();
        }
        // 豆包运行时和安装根下的启动器同名。只在父级有同厂同名入口时合并进程证据。
        if trace.source == "process" && !trace.publisher.is_empty()
            && crate::discover::norm_path(&trace.path).ends_with("/app/doubao.exe") {
            if let Some(root) = path.parent().and_then(Path::parent) {
                let launcher = crate::discover::norm_path(&root.join("Doubao.exe").to_string_lossy());
                if let Some(parent) = store.traces.iter().find(|t| t.executable
                    && matches!(t.source.as_str(), "shortcut" | "registry")
                    && !classifier::maintenance_entry(&t.name, &t.path)
                    && t.publisher.eq_ignore_ascii_case(&trace.publisher)
                    && crate::discover::norm_path(&t.path) == launcher) {
                    trace.path = parent.path.clone();
                }
            }
        }
    }
    let known = known_products();
    let mut choices = store.decisions.clone();
    for (stable, original) in &store.aliases {
        if let Some(choice) = store.decisions.get(original) { choices.insert(stable.clone(),choice.clone()); }
    }
    let mut candidates = classifier::classify(&metadata, &known, rules, &choices);
    for c in &mut candidates {
        if let Some(original) = store.aliases.get(&c.id) { c.id = original.clone(); }
    }
    let legacy = reg::discovered();
    restore_launchers(store,&known,&legacy,&mut candidates);
    refresh_candidate_labels(store, &mut candidates);
    candidates
}

fn refresh_candidate_labels(store: &DiscoveryStore, candidates: &mut [Candidate]) {
    for c in candidates {
        if let Some(label) = c.known_id.as_deref().and_then(|id| installed_label(store,id,Path::new(&c.path))) {
            c.name = label;
        }
    }
}

fn restore_launchers(store:&DiscoveryStore, known:&[KnownProduct], legacy:&[AppDef], candidates:&mut [Candidate]) {
    // 以实际路径、入口键取回原始快捷方式，避免按规范名反查丢失中英文别名。
    let mut launches = BTreeMap::new();
    for t in store.traces.iter().filter(|t| !t.launch.is_empty()) {
        let key = (crate::discover::norm_path(&t.path), t.entry_key.to_ascii_lowercase());
        launches.entry(key).or_insert_with(Vec::new).push(t);
    }
    for candidate in candidates {
        if candidate.status == "pending" && candidate.decision.is_empty() && legacy.iter().any(|a|
            !a.id.starts_with("auto-inventory-") && a.name == candidate.name
            && a.exes.first().is_some_and(|p| crate::discover::norm_path(p) == crate::discover::norm_path(&candidate.path))) {
            candidate.status = "recognized".into();
            candidate.reasons.push("沿用历史已收录记录；未新增账号隔离能力".into());
        }
        let key = (crate::discover::norm_path(&candidate.path), candidate.entry_key.to_ascii_lowercase());
        candidate.launch = launches.get(&key).and_then(|items| items.iter()
            .filter(|t| t.executable && !classifier::maintenance_entry(&t.name, &t.path))
            .filter(|t| match &candidate.known_id {
                Some(id) => classifier::known_match(t, &known).is_some_and(|(owner, _)| owner == *id),
                None => norm(&t.name) == norm(&candidate.name),
            })
            .min_by_key(|t| (norm(&t.name) != norm(&candidate.name), &t.launch)))
            .map(|t| t.launch.clone()).unwrap_or_default();
        if !candidate.entry_key.is_empty() && candidate.launch.is_empty() {
            candidate.executable = false;
        }
        if !candidate.executable && candidate.status == "recognized" {
            candidate.status = "pending".into();
        }
    }
}

fn candidate_app(c: &Candidate, previous: &[AppDef]) -> AppDef {
    // 已收录记录保持旧 id，避免一次架构升级打断原有列表顺序/引用。
    let old = previous.iter().find(|a| a.id == c.id).or_else(|| previous.iter().find(|a|
        !a.id.starts_with("auto-inventory-") && a.name == c.name
        && a.exes.first().is_some_and(|p| crate::discover::norm_path(p) == crate::discover::norm_path(&c.path))));
    crate::agent_capabilities::new_entry(old.map(|a| a.id.clone()).unwrap_or_else(|| c.id.clone()),
        c.name.clone(), c.path.clone())
}

fn apps_for(candidates: &[Candidate], skip: &HashSet<String>, previous: &[AppDef]) -> Vec<(AppDef, String)> {
    candidates.iter().filter(|c| c.status == "recognized" && c.executable && trace_exe(&c.path).is_some())
        .filter(|c| {
            // 只有已有明确产品认领时才按旧的 exe 键去重；共享宿主中的不同新入口不互吞。
            !c.known_id.as_ref().is_some_and(|_| crate::discover::claimed_by_manual(skip, &c.name, &c.path))
        })
        .map(|c| (candidate_app(c, previous), c.launch.clone())).collect()
}

fn rejected_ids(candidates: &[Candidate], previous: &[AppDef]) -> HashSet<String> {
    candidates.iter().filter(|c| c.status == "excluded" || (c.status == "pending" && c.executable))
        .map(|c| candidate_app(c, previous).id).collect()
}

/// 这个内置产品在本机到底有几处**安装**（按 exe 绝对路径归一后去重）。
///
/// "多入口或多安装不能随意挑一个顶掉内置条目"这条保护要按安装位置算，不能按卡片数算：
/// 分类器改动前，同一个 exe 会被两种叫法（"Coze 1.1.53" 与「扣子」）拆成两张卡，
/// 用卡片数判就变成"有两份安装"，本机路径覆盖永远写不进去，内置卡也就一直找不到 exe
/// （2026-12-12 用户报的重复卡就是这么卡住的）。同一路径的多张卡只是一份安装，
/// 真有两份安装（便携版 + 安装版）时仍然拒绝自动挑一个。
fn single_install<'a>(matches: &[&'a Candidate]) -> Option<&'a Candidate> {
    let installs: BTreeMap<(String, String), &'a Candidate> = matches
        .iter()
        .map(|c| ((crate::discover::norm_path(&c.path), c.entry_key.to_ascii_lowercase()), *c))
        .collect();
    if installs.len() != 1 {
        return None;
    }
    // 同一路径有多张卡时挑哪张不能取决于插入顺序（BTreeMap 同键后写覆盖前写）：
    // 按显示名排序取第一张，结果可复现。
    let path = installs.keys().next()?;
    matches
        .iter()
        .filter(|c| crate::discover::norm_path(&c.path) == path.0)
        .min_by_key(|c| c.name.to_lowercase())
        .copied()
}

// 旧版没有保存参数摘要时，仅允许原产品专用 exe 原地更名的无参数快捷方式。
// 安装记录、旧名称、当前路径、新快捷方式四项必须一致。共享宿主绝不推断。
fn can_rebind(store: &DiscoveryStore, app: &AppDef, current: Option<&Path>, candidate: &Candidate) -> bool {
    if candidate.launch.is_empty() { return false; }
    let same_path = |path: &Path| crate::discover::norm_path(&path.to_string_lossy())
        == crate::discover::norm_path(&candidate.path);
    if current.is_some_and(|p| !same_path(p)) { return false; }
    if let Some(key) = store.launcher_keys.get(&app.id) { return key == &candidate.entry_key; }
    let Some(old) = store.launchers.get(&app.id).map(Path::new) else { return false };
    let Some(exe) = current.and_then(Path::file_name) else { return false };
    if !old.extension().is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
        || !old.file_stem().is_some_and(|s| norm(&s.to_string_lossy()) == norm(&app.name))
        || app.id.starts_with("custom-") || classifier::generic_exe(&candidate.path)
        || !app.exes.iter().any(|p| Path::new(p).file_name().is_some_and(|s| s.eq_ignore_ascii_case(exe)))
        || !candidate.entry_key.is_empty() || !valid_shortcut(&candidate.launch) {
        return false;
    }
    let matching = |t: &&ProgramTrace| t.executable && same_path(Path::new(&t.path))
        && !classifier::maintenance_entry(&t.name, &t.path);
    let mut links = store.traces.iter().filter(matching).filter(|t| t.source == "shortcut");
    let Some(link) = links.next() else { return false };
    links.next().is_none() && link.launch == candidate.launch && link.entry_key.is_empty()
        && !link.publisher.trim().is_empty()
        && store.traces.iter().filter(matching).any(|r| r.source == "registry"
            && r.publisher.eq_ignore_ascii_case(&link.publisher)
            && (r.name == link.name || r.name.starts_with(&format!("{} ", link.name))))
}

fn repair_known(store: &mut DiscoveryStore, candidates: &[Candidate]) -> Result<HashSet<String>, String> {
    let mut repaired = HashSet::new();
    let known: Vec<_> = reg::apps().into_iter().chain(reg::custom_apps()).collect();
    for app in known {
        let current = reg::resolve_exe(&app);
        let lost_entry = store.launchers.get(&app.id)
            .is_some_and(|entry| !valid_shortcut(entry) && !valid_package_entry(entry));
        if current.is_some() && !lost_entry { continue; }
        let matches: Vec<&Candidate> = candidates.iter().filter(|c| c.status == "recognized" && c.executable
            && c.known_id.as_deref() == Some(app.id.as_str()) && trace_exe(&c.path).is_some()).collect();
        // 多入口或多安装不能随意挑一个顶掉内置条目。
        let Some(candidate) = single_install(&matches) else { continue };
        if lost_entry && !can_rebind(store, &app, current.as_deref(), candidate) { continue; }
        if current.is_none() { reg::set_exe_override_checked(&app.id, &candidate.path)?; }
        store.launcher_keys.insert(app.id.clone(), candidate.entry_key.clone());
        if !candidate.launch.is_empty() { store.launchers.insert(app.id.clone(), candidate.launch.clone()); }
        else { store.launchers.remove(&app.id); }
        repaired.insert(app.id);
    }
    Ok(repaired)
}

fn sync_candidates(store: &mut DiscoveryStore, candidates: &[Candidate]) -> Result<HashSet<String>, String> {
    reg::invalidate_app_paths();
    let repaired = repair_known(store, candidates)?;
    let previous = reg::discovered();
    let skip = reg::local_claimed_names();
    let mut kept = Vec::new();
    for (app, launch) in apps_for(candidates, &skip, &previous) {
        if !launch.is_empty() { store.launchers.insert(app.id.clone(), launch); }
        else { store.launchers.remove(&app.id); }
        kept.push(app);
    }
    // 先确保持久化入口，不能留下一个丢了参数的共享宿主。
    write_json(&state_file(), &store)?;
    reg::reconcile_discovered(kept.clone(), &rejected_ids(candidates, &previous))?;
    // 旧条目的 exe 已随自升级失效（版本目录被换掉），而同一宿主的新版本已经被盘点收成
    // 新条目时，把账号卡、排序、隐藏、路径覆盖与到期记录整体迁到新条目，旧条目退出。
    // 不迁的话侧栏会同时挂两张同名卡，旧卡上的账号和「打开客户端」都指向已删除的 exe。
    let moves = successor_migrations(&previous, &kept);
    if !moves.is_empty() { migrate_successors(&moves, store)?; }
    Ok(repaired)
}

/// 旧条目 → 新条目 的接替关系：仅当旧条目的 exe 文件已不存在、且恰有一个新条目的 exe
/// 与它落在同一个宿主（路径去掉版本号目录后一致、文件名相同）时才迁移。
/// 旧 exe 还在（只是快捷方式丢了）或候选不唯一时都不动，避免误把两台安装并成一张卡。
fn successor_migrations(previous: &[AppDef], fresh: &[AppDef]) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for old in previous {
        let Some(old_exe) = old.exes.first() else { continue };
        if old_exe.trim().is_empty() || Path::new(old_exe).is_file() { continue; }
        let key = classifier::stable_path(old_exe);
        if key.is_empty() { continue; }
        let hits: Vec<&AppDef> = fresh.iter().filter(|n| n.id != old.id
            && n.exes.first().is_some_and(|e| Path::new(e).is_file() && classifier::stable_path(e) == key)).collect();
        if hits.len() != 1 { continue; }
        out.push((old.id.clone(), hits[0].id.clone(), hits[0].exes[0].clone()));
    }
    out
}

/// 在配置对象上做条目换名：排序原位替换并去重、隐藏同步、换号/能力覆盖键跟着搬。
fn migrate_config_ids(cfg: &mut Value, old: &str, new: &str) -> bool {
    if old.is_empty() || new.is_empty() || old == new { return false; }
    let mut changed = false;
    let swap = |list: &mut Vec<String>| -> bool {
        let mut hit = false;
        for x in list.iter_mut() {
            if x == old { *x = new.to_string(); hit = true; }
        }
        if hit {
            let mut seen = HashSet::new();
            list.retain(|x| seen.insert(x.clone()));
        }
        hit
    };
    if let Some(order) = cfg["settings"]["app_order"].as_array() {
        let mut list: Vec<String> = order.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        if swap(&mut list) { cfg["settings"]["app_order"] = json!(list); changed = true; }
    }
    if let Some(hidden) = cfg["hidden"].as_array() {
        let mut list: Vec<String> = hidden.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        if swap(&mut list) { cfg["hidden"] = json!(list); changed = true; }
    }
    for map in ["swaps", "app_caps"] {
        if let Some(obj) = cfg[map].as_object_mut() {
            if let Some(v) = obj.remove(old) {
                obj.entry(new.to_string()).or_insert(v);
                changed = true;
            }
        }
    }
    changed
}

/// 把 base/instances/<old> 下的账号卡搬到新条目目录并改写卡片里的 app 字段。
/// 目标已有同名卡时不覆盖（保留现状）；旧目录搬空后只删空目录本身。
fn migrate_instances_in(base: &Path, old: &str, new: &str) -> Result<usize, String> {
    let src = base.join("instances").join(old);
    let dst = base.join("instances").join(new);
    let Ok(rd) = fs::read_dir(&src) else { return Ok(0) };
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false)).collect();
    files.sort();
    let mut moved = 0usize;
    for path in files {
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        let Some(mut card) = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
        let target = dst.join(path.file_name().unwrap());
        if target.exists() { continue; }
        if let Some(obj) = card.as_object_mut() { obj.insert("app".into(), json!(new)); }
        fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
        let body = serde_json::to_string_pretty(&card).map_err(|e| e.to_string())?;
        let tmp = target.with_extension("json.tmp-migrate");
        fs::write(&tmp, &body).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&path);
        if crate::secrets::available() {
            let from = reg::token_id(old, name);
            if let Some(t) = crate::secrets::get(&from) {
                crate::secrets::put(&reg::token_id(new, name), &t);
                crate::secrets::remove(&from);
                let _ = crate::secrets::flush();
            }
        }
        moved += 1;
    }
    if moved > 0 && fs::read_dir(&src).map(|mut r| r.next().is_none()).unwrap_or(false) {
        let _ = fs::remove_dir(&src);
    }
    Ok(moved)
}

fn migrate_successors(moves: &[(String, String, String)], store: &mut DiscoveryStore) -> Result<(), String> {
    for (old, new, new_exe) in moves {
        let mut cfg = reg::load_config();
        if migrate_config_ids(&mut cfg, old, new) { reg::save_config_checked(&cfg)?; }
        migrate_instances_in(&reg::base_dir(), old, new)?;
        reg::clear_exe_override(old);
        reg::set_exe_override_checked(new, new_exe)?;
        crate::expiry_ledger::migrate_app_id(old, new)?;
        if let Some(launch) = store.launchers.remove(old) { store.launchers.entry(new.clone()).or_insert(launch); }
        if let Some(key) = store.launcher_keys.remove(old) { store.launcher_keys.entry(new.clone()).or_insert(key); }
        reg::forget_discovered_checked(old)?;
    }
    write_json(&state_file(), store)
}

fn view_of(store: &DiscoveryStore, candidates: &[Candidate], rules_error: &str) -> Value {
    let mut counts = BTreeMap::<String, usize>::new();
    for c in candidates { *counts.entry(c.status.clone()).or_default() += 1; }
    let installed = installed_products(store);
    let products: Vec<_> = installed.values().filter(|p| p.is_agent()).collect();
    let tools: Vec<_> = installed.values().filter(|p| p.is_tool()).collect();
    let cfg = reg::load_config();
    let snap = crate::procs::snapshot();
    let capabilities:BTreeMap<_,_> = reg::all_apps_raw().into_iter()
        .filter(|a| installed.contains_key(&a.id))
        .map(|a| {
            let mut caps=crate::agent_capabilities::resolve(&cfg,&a);
            if let Some(p)=installed.get(&a.id).filter(|p|p.is_agent() && caps.launch_only) {
                let exe=Path::new(&p.path);
                caps.attach(&a,exe,direct_from_store(store,&a,exe),&cfg,&snap);
            }
            (a.id.clone(),caps)
        }).collect();
    json!({"ok":true,"candidates":candidates,"counts":counts,
        "capabilities":capabilities,"roots":crate::discover::ai_install_roots(),"scanned_at":store.scanned_at,
        "rules_path":rules_file().to_string_lossy(),"rules_error":rules_error,"probe_error":store.probe_error,
        "products":products,"tools":tools,"copilot_host":installed.get("github-copilot").filter(|p| !p.extension_verified),
        "report":store.report,"local_only":true,"schema_version":2})
}

pub fn discovery_view() -> Value {
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    match read_store() {
        Ok(store) => { let (rules, error) = load_rules(); view_of(&store, &classify_store(&store, &rules), &error) }
        Err(e) => json!({"ok":false,"msg":e}),
    }
}

#[cfg(test)]
pub(crate) fn preview() -> Result<Vec<Candidate>, String> {
    let (traces, warning) = probe()?;
    if !warning.is_empty() { return Err(warning); }
    let mut store = read_store()?;
    store.traces = traces;
    Ok(classify_store(&store, &load_rules().0).into_iter()
        .filter(|c| c.status == "recognized" && c.executable).collect())
}

// Parameterized or shared shortcuts must never be silently turned into direct program launches.
fn direct_from_store(s:&DiscoveryStore,app:&AppDef,exe:&Path)->bool{
    let matches=|t:&&ProgramTrace| t.executable && crate::procs::profile_windows::same_path(Path::new(&t.path),exe);
    if s.traces.iter().filter(matches).any(|t|!t.entry_key.is_empty() && !classifier::maintenance_entry(&t.name,&t.path)){return false;}
    if let Some(entry)=s.launchers.get(&app.id){
        return valid_shortcut(entry) && s.traces.iter().filter(matches).any(|t| t.launch==*entry && t.source=="shortcut" && t.entry_key.is_empty() && !classifier::maintenance_entry(&t.name,&t.path));
    }
    s.traces.iter().any(|t|matches(&t) && t.entry_key.is_empty() && !classifier::maintenance_entry(&t.name,&t.path)) || app.id.starts_with("custom-")
}

pub(crate) fn unique_stem(app:&AppDef,exe:&Path)->bool{
    let Some(stem)=exe.file_stem() else{return false;};
    let same=|p:&Path|p.file_stem().is_some_and(|s|crate::agent_capabilities::same_source_name(s, stem));
    if reg::all_apps_raw().iter().any(|a|a.id!=app.id &&
        a.exes.iter().any(|x|same(Path::new(x)))) {return false;}
    cached_entry_check(app,|data| !data.traces.iter().filter(|t|t.executable).any(|t|{
        let p=Path::new(&t.path);
        same(p) && !crate::procs::profile_windows::same_path(exe,p)
    }))
}

// State refreshes every few seconds. Decode the inventory once per changed snapshot,
// never once per program per refresh. Actions bypass the cache.
pub(crate) fn cached_direct_entry(app:&AppDef,exe:&Path)->bool{
    cached_entry_check(app, |s| direct_from_store(s,app,exe))
}
fn cached_entry_check(app:&AppDef, check:impl FnOnce(&DiscoveryStore)->bool)->bool{
    with_cached_store(app.adaptive && !app.discovered,check)
}
fn with_cached_store(manual:bool,check:impl FnOnce(&DiscoveryStore)->bool)->bool{
    type Cached = (PathBuf,std::time::SystemTime,u64,DiscoveryStore);
    static CACHE:Mutex<Option<Cached>>=Mutex::new(None);
    let path=state_file();
    let Ok(meta)=fs::metadata(&path) else{return manual && !path.exists()};
    let Ok(ts)=meta.modified() else{return false};
    let mut cache=CACHE.lock().unwrap_or_else(|e|e.into_inner());
    if !cache.as_ref().is_some_and(|(p,t,n,_)|*p==path && *t==ts && *n==meta.len()){
        let Ok(store)=read_store() else{return false};
        *cache=Some((path,ts,meta.len(),store));
    }
    check(&cache.as_ref().unwrap().3)
}

pub(crate) fn direct_entry(app:&AppDef,exe:&Path)->bool{
    read_store().is_ok_and(|s|direct_from_store(&s,app,exe))
}

pub(crate) fn launch_entry(app_id: &str) -> Result<Option<PathBuf>, String> {
    // 不接收前端任意路径/命令。账本损坏不能降级执行丢参数的宿主。
    let store = read_store()?;
    let Some(raw) = store.launchers.get(app_id) else { return Ok(None) };
    let path = PathBuf::from(raw);
    // 已收录后若原入口被删除，仍交给启动层报错，不能降级执行丢参数的宿主。
    if valid_package_entry(raw) || (path.is_absolute() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
        Ok(Some(path))
    } else { Err("原始启动入口记录不可用，请重新扫描 Agent，未降级启动共享宿主".into()) }
}

pub fn scan() -> Value {
    // 探测可耗时数秒。读写决定前才拿锁，并重新加载，保留扫描中途的人工选择。
    let result = probe();
    let _command = crate::commands::cmd_guard();
    let _guard = DISCOVERY_IO.lock().unwrap_or_else(|p| p.into_inner());
    let mut store = match read_store() { Ok(s) => s, Err(e) => return json!({"ok":false,"msg":e}) };
    let (rules, rules_error) = load_rules();
    if !rules_error.is_empty() { return json!({"ok":false,"msg":rules_error}); }
    let traces = match result {
        Ok((traces, warning)) if warning.is_empty() => traces,
        other => {
            let error = match other { Err(e) => e, Ok((_, w)) => format!("{w}，已保留上次结果") };
            store.probe_error = error.clone();
            let _ = write_json(&state_file(), &store);
            return json!({"ok":false,"msg":error});
        }
    };
    for (id, launch) in &store.launchers {
        if let Some(old) = store.traces.iter().find(|t| !launch.is_empty() && t.launch == *launch) {
            store.launcher_keys.entry(id.clone()).or_insert_with(|| old.entry_key.clone());
        }
    }
    store.traces = traces;
    discard_wrong_hosts(&mut store);
    store.probe_error.clear();
    // 仅在旧绑定的多项证据一致时修复更名后的无参数专用入口。
    let mut candidates = classify_store(&store, &rules);
    let repaired = match sync_candidates(&mut store, &candidates) {
        Ok(ids) => ids, Err(e) => return json!({"ok":false,"msg":format!("收录未完成，请重试。{e}")}),
    };
    if !repaired.is_empty() { refresh_candidate_labels(&store, &mut candidates); }
    let products = installed_products(&store);
    let mut report = compare(store.products.as_ref(), &products, &repaired);
    separate_reclassified(&mut report, &candidates);
    let msg = format!("扫描完成，找到 {} 个可用 Agent", products.values().filter(|p| p.is_agent()).count());
    store.products = Some(products);
    store.report = Some(report);
    store.scanned_at = chrono::Local::now().to_rfc3339();
    if let Err(e) = write_json(&state_file(), &store) { return json!({"ok":false,"msg":e}); }
    json!({"ok":true,"msg":msg,"discovery":view_of(&store,&candidates,"")})
}

fn validate_roots(value:&Value) -> Result<Vec<String>,String> {
    let Some(items) = value.as_array().filter(|v| v.len()<=32) else {return Err("请提供不超过 32 个本地目录".into())};
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let raw = item.as_str().ok_or("目录格式不正确")?.trim().trim_matches('"');
        let path = Path::new(raw);
        let local = matches!(path.components().next(),Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_)));
        if !local || !software_probe::local(path) || path.parent().is_none() || path == reg::home()
            || path.components().any(|c| matches!(c, std::path::Component::ParentDir))
            || path.ancestors().any(software_probe::is_link) || !path.is_dir() {
            return Err(format!("请选择已存在的本地程序目录，不能是磁盘根、用户主目录或联接目录。请检查 {raw}"));
        }
        if seen.insert(crate::discover::norm_path(raw).trim_end_matches('/').to_owned()) { roots.push(raw.to_string()); }
    }
    Ok(roots)
}

pub fn handle_action(payload: &Value) -> Option<Value> {
    let action = payload["action"].as_str()?;
    if action == "discovery_view" { return Some(discovery_view()); }
    if action == "discovery_roots" {
        let roots = match validate_roots(&payload["roots"]) {
            Ok(roots) => roots, Err(msg) => return Some(json!({"ok":false,"msg":msg})),
        };
        let mut config = reg::load_config();
        config["ai_roots"] = json!(roots);
        if let Err(msg) = reg::save_config_checked(&config) { return Some(json!({"ok":false,"msg":msg})); }
        return Some(discovery_view());
    }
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
        if decision == "include" && (candidate.status != "pending" || candidate.known_id.is_some()
            || !candidate.executable || trace_exe(&candidate.path).is_none()
            || (!candidate.launch.is_empty() && !valid_shortcut(&candidate.launch) && !valid_package_entry(&candidate.launch))) {
            return json!({"ok":false,"msg":"此线索没有有效启动入口，或属于辅助程序，不能直接收录"});
        }
        if decision == "exclude" && candidate.known_id.is_some() { return json!({"ok":false,"msg":"此程序由现有产品清单管理，不在候选审核中移除"}); }
        if decision == "reset" { store.decisions.remove(id); } else { store.decisions.insert(id.into(), decision.into()); }
    }
    let candidates = classify_store(&store, &rules);
    let before = installed_products(&store);
    if let Err(e) = sync_candidates(&mut store, &candidates) { return json!({"ok":false,"msg":e}); }
    // 人工审核改变列表，不应在下次扫描时误报为安装或缺失。
    let after = installed_products(&store);
    if let Some(baseline) = &mut store.products {
        baseline.retain(|id, _| !before.contains_key(id) || after.contains_key(id));
        for (id, product) in after {
            if !before.contains_key(&id) { baseline.insert(id, product); }
        }
    }
    if let Err(e) = write_json(&state_file(), &store) { return json!({"ok":false,"msg":e}); }
    let mut result = view_of(&store, &candidates, "");
    result["msg"] = json!("发现规则/审核决定已保存在本机；未移动或删除程序及账号文件");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_maintenance_tools_and_editor_hosts_never_count_as_agent_changes() {
        let mut old = Products::new();
        for (id, name, file) in [("bad","卸载 妙手","unins000.exe"),
                ("tool","Magpie","magpie.exe"),("github-copilot","GitHub Copilot","Code.exe")] {
            old.insert(id.into(), Product { id:id.into(), name:name.into(), path:file.into(), hidden:true, extension_verified:false });
        }
        assert_eq!(old.values().filter(|p| p.is_tool()).count(), 1);
        assert!(compare(Some(&old), &Products::new(), &HashSet::new()).missing.is_empty());
        assert!(compare(Some(&Products::new()), &old, &HashSet::new()).added.is_empty());
    }

    #[test]
    fn copilot_add_remove_with_same_editor_path() {
        let id = "github-copilot";
        let host = Products::from([(id.into(), Product { id:id.into(), name:"GitHub Copilot".into(),
            path:"Code.exe".into(), hidden:false, extension_verified:false })]);
        let mut installed = host.clone();
        installed.get_mut(id).unwrap().extension_verified = true;
        let changes = |a, b| compare(Some(a), b, &HashSet::new());
        assert_eq!(changes(&host,&installed).added.len(),1);
        assert_eq!(changes(&installed,&host).missing.len(),1);
        assert!(changes(&installed,&installed).added.is_empty());
    }

    #[test]
    fn compare_uses_products_not_traces_and_baseline_can_be_empty() {
        let product = |id: &str, name: &str, path: &str| (id.to_string(), Product {
            id:id.into(), name:name.into(), path:path.into(), hidden:false, extension_verified:false,
        });
        let before = Products::from([
            product("chat","ChatGPT","C:/v1/ChatGPT.exe"),
            product("wb","WorkBuddy","D:/WorkBuddy.exe"),
            product("db","豆包","D:/Doubao.exe"),
            product("old","别名","C:/old.exe"),
        ]);
        let now = Products::from([
            product("chat","ChatGPT","C:/v2/ChatGPT.exe"),
            product("wb","WorkBuddy",r"d:\workbuddy.exe"),
            product("new","别名","C:/new.exe"),
            product("fixed","扣子","D:/Coze.exe"),
        ]);
        let first = compare(None, &before, &HashSet::new());
        assert!(first.first_run && first.added.is_empty() && first.missing.is_empty());
        let second = compare(Some(&before), &now, &HashSet::from(["fixed".into()]));
        assert!(second.added.is_empty());
        assert_eq!(second.changed.len(), 2);
        assert_eq!(second.missing.len(), 1);
        assert_eq!(second.missing[0].name, "豆包");
        assert_eq!(second.repaired[0].name, "扣子");
        let repeat = compare(Some(&now), &now, &HashSet::new());
        assert!(repeat.changed.is_empty() && repeat.added.is_empty() && repeat.missing.is_empty());
        assert_eq!(compare(Some(&Products::new()), &now, &HashSet::new()).added.len(), 4);
    }

    #[test]
    fn old_wrong_shortcuts_are_removed_without_touching_custom_entries() {
        let shortcut = r"C:\Desktop\ChatGPT.lnk";
        let mut store = DiscoveryStore { version:1, ..Default::default() };
        store.traces.push(ProgramTrace { path:r"D:\Browser\firefox.exe".into(),
            launch:shortcut.into(), ..Default::default() });
        store.launchers.insert("codex-desktop".into(), shortcut.into());
        store.launchers.insert("custom-site".into(), shortcut.into());
        store.launchers.insert("workbuddy".into(), r"shell:AppsFolder\WorkBuddyShareTarget_123!Share".into());
        discard_wrong_hosts(&mut store);
        assert_eq!(store.launchers.len(), 1);
        assert_eq!(store.launchers["custom-site"], shortcut);
    }

    #[test]
    fn runtime_and_launcher_fold_only_for_matched_publisher_and_package_disambiguates_cli() {
        let mut s = DiscoveryStore::default();
        let launcher = ProgramTrace { source:"shortcut".into(), path:"D:/Doubao/Doubao.exe".into(),
            name:"豆包".into(), executable:true, publisher:"A".into(), ..Default::default() };
        s.traces.push(ProgramTrace { source:"process".into(), path:"D:/Doubao/app/Doubao.exe".into(), ..launcher.clone() });
        s.traces.push(launcher);
        let classify = |s: &DiscoveryStore| classify_store(s,&RuleSet::default());
        assert_eq!(classify(&s).len(),1);
        s.traces[0].publisher = "B".into();
        assert_eq!(classify(&s).len(),2);
        s.traces = vec![ProgramTrace { source:"package-entry".into(), name:"Claude".into(),
            package_id:"Claude_pzs8sxrjxfjjc".into(), path:"D:/Store/Claude.exe".into(),
            launch:"shell:AppsFolder\\Claude_pzs8sxrjxfjjc!Claude".into(), entry_key:"Claude".into(),
            executable:true, ..Default::default() }];
        assert_eq!(classify(&s)[0].known_id.as_deref(),Some("claude-desktop"));
    }

    #[test]
    fn renamed_dedicated_shortcut_recovers_only_with_independent_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("Coze.exe");
        let link = temp.path().join("TRAE轻量版.lnk");
        for path in [&exe,&link] { fs::write(path,b"x").unwrap(); }
        let app = reg::apps().into_iter().find(|a| a.id == "coze").unwrap();
        let mut store = DiscoveryStore { version:1, ..Default::default() };
        store.launchers.insert("coze".into(), temp.path().join("扣子.lnk").to_string_lossy().into_owned());
        let shortcut = ProgramTrace { name:"TRAE轻量版".into(), source:"shortcut".into(), executable:true,
            path:exe.to_string_lossy().into_owned(), publisher:"ByteDance".into(),
            launch:link.to_string_lossy().into_owned(), ..Default::default() };
        store.traces.push(ProgramTrace { source:"registry".into(), name:"TRAE轻量版 1.1.54".into(),
            launch:String::new(), ..shortcut.clone() });
        store.traces.push(shortcut.clone());
        let cards = classify_store(&store, &RuleSet::default());
        assert_eq!(cards.len(),1);
        assert_eq!(cards[0].launch,shortcut.launch);
        let eligible = |s: &DiscoveryStore| can_rebind(s,&app,Some(&exe),&cards[0]);
        assert!(eligible(&store));
        assert!(installed_label(&store,"coze",&exe).is_none());
        let mut repaired = DiscoveryStore { traces:store.traces.clone(), ..Default::default() };
        assert_eq!(installed_label(&repaired,"coze",&exe).as_deref(),Some("TRAE轻量版"));
        assert!(repaired.launchers.is_empty());
        repaired.launchers.insert("coze".into(),shortcut.launch.clone());
        let mut immediate = classify_store(&store, &RuleSet::default());
        refresh_candidate_labels(&repaired,&mut immediate);
        assert_eq!(immediate[0].name,"TRAE轻量版");
        assert_eq!(installed_label(&repaired,"coze",&exe).as_deref(),Some("TRAE轻量版"));
        let after = classify_store(&repaired,&RuleSet::default());
        assert_eq!(after.len(),1);
        assert_eq!(after[0].known_id.as_deref(),Some("coze"));
        assert_eq!(after[0].name,"TRAE轻量版");
        assert_eq!(after[0].id,cards[0].id);
        repaired.traces[0].publisher = "Unrelated".into();
        assert!(installed_label(&repaired,"coze",&exe).is_none());
        repaired.traces.remove(0);
        assert!(installed_label(&repaired,"coze",&exe).is_none());
        assert!(!can_rebind(&store,&app,None,&cards[0]));
        store.launcher_keys.insert("coze".into(),"original-args".into());
        assert!(!eligible(&store));
        store.launcher_keys.clear();
        store.traces.push(ProgramTrace { entry_key:"variant".into(), ..shortcut });
        assert!(!eligible(&store));
        store.traces.pop();
        store.traces[0].publisher = "other".into();
        assert!(!eligible(&store));
    }

    #[test]
    #[ignore = "runs actual local Windows probe with extra temporary installation directory"]
    fn real_discovery_new_install() {
        // 写入测试仅在专用子进程执行，数据根必须是刚创建的空目录，不能改动运行中驾驶舱的数据。
        if let Some(root) = std::env::var_os("COCKPIT_TEST_DISCOVERY_REPLAY") {
            let root=PathBuf::from(root);
            assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
            assert!(root.file_name().unwrap().to_string_lossy().starts_with("cockpit-scan-"));
            assert_eq!(reg::base_dir(), root.join("replay"));
            fs::create_dir(reg::base_dir()).unwrap();
            let traces: Vec<ProgramTrace> = serde_json::from_slice(&fs::read(root.join("sample.json")).unwrap()).unwrap();
            let helper=traces.iter().find(|t|t.executable && t.name=="SyncHelper").unwrap();
            let (_, [_,old])=classifier::legacy_binding(helper).unwrap();
            let wrong=crate::agent_capabilities::new_entry(old,helper.name.clone(),helper.path.clone());
            reg::save_config_checked(&json!({"discovered_apps":[wrong]})).unwrap();
            write_json(&state_file(),&DiscoveryStore { version:1, traces, ..Default::default() }).unwrap();
            let mut id=String::new();
            for _ in 0..2 {
                let mut store=read_store().unwrap();
                let cards=classify_store(&store,&RuleSet::default());
                sync_candidates(&mut store,&cards).unwrap();
                let apps=reg::discovered_seen();
                assert_eq!(apps.len(),1);
                assert_eq!(apps[0].name,"Moonrise");
                if !id.is_empty() {assert_eq!(id, apps[0].id);}
                id=apps[0].id.clone();
            }
            for (decision,count) in [("exclude",0),("reset",1)] {
                let result=handle_action(&json!({"action":"discovery_decide","id":id,"decision":decision})).unwrap();
                assert_eq!(result["ok"],true,"{}",result["msg"]);
                assert_eq!(reg::discovered_seen().len(),count);
            }
            let inspect=||discovery_view()["capabilities"][&id]["adaptive"].clone();
            let initial=inspect();
            assert_eq!(initial["family"],"Electron 客户端","{initial:?}");
            assert_eq!(initial["multi"],false);
            assert_eq!(initial["quota"],false);
            let quota=root.join("roaming/Moonrise/quota.json");
            fs::create_dir_all(quota.parent().unwrap()).unwrap();
            fs::write(&quota,br#"{"quota":{"total":200,"used":37,"user_id":"not-for-ui"}}"#).unwrap();
            let with_meter=inspect();
            assert_eq!(with_meter["default_meter"]["left"],163.0,"{with_meter:?}");
            assert!(!with_meter.to_string().contains("not-for-ui"));
            fs::write(&quota,br#"{"quota":{"used":300,"total":200}}"#).unwrap();
            assert_eq!(inspect()["quota"],false);
            println!("audit adaptive: unlisted Electron trial offered, multi=false, 163/200 locally, invalid snapshot cleared");
            println!("audit replay: stale removed, repeat stable, ignore and restore persisted");
            return;
        }
        let folder=tempfile::tempdir().unwrap();
        for (name,desc) in [("Moonrise","AI coding assistant"),("UsualText","Text editor"),
            ("SyncHelper","AI assistant helper"),("AgentMonitor","Monitoring agent")] {
            let dir=folder.path().join(name);
            fs::create_dir_all(dir.join("resources/app")).unwrap();
            fs::write(dir.join(format!("{name}.exe")),b"fixture only").unwrap();
            if name=="Moonrise" {
                fs::create_dir(dir.join("locales")).unwrap();
                for file in ["resources.pak","icudtl.dat"] {fs::write(dir.join(file),b"fixture only").unwrap();}
            }
            fs::write(dir.join("resources/app/package.json"),json!({"name":name,"description":desc}).to_string()).unwrap();
        }
        // Windows PowerShell 5 的 ConvertFrom-Json 可能返回嵌套数组，必须同时验证两个目录。
        let empty=tempfile::tempdir().unwrap();
        let (traces,warning)=software_probe::collect(&[empty.path().into(),folder.path().into()],&BTreeMap::new()).unwrap();
        assert!(warning.is_empty(),"{warning}");
        let sample:Vec<_>=traces.into_iter().filter(|t|Path::new(&t.path).starts_with(folder.path())).collect();
        // 非内置、无规则、从真实磁盘采集元数据，在内存里走到侧栏登记对象。
        let results=classifier::classify(&sample,&[],&RuleSet::default(),&BTreeMap::new());
        let apps=apps_for(&results,&HashSet::new(),&[]);
        assert_eq!(results.len(),4,"{results:?}");
        assert_eq!(apps.len(),1,"{results:?}");
        let app=&apps[0].0;
        assert_eq!(app.name,"Moonrise");
        assert!(crate::agent_capabilities::resolve(&Value::Null,app).launch_only);
        println!("audit synthetic candidates={} admitted={} base_launch_only=true",results.len(),app.name);
        let dir=tempfile::Builder::new().prefix("cockpit-scan-").tempdir().unwrap();
        write_json(&dir.path().join("sample.json"), &sample).unwrap();
        let status=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact","inventory::tests::real_discovery_new_install","--nocapture"])
            .env("COCKPIT_TEST_DISCOVERY_REPLAY",dir.path())
            .env("APPDATA",dir.path().join("roaming")).env("LOCALAPPDATA",dir.path().join("local"))
            .env("AGENT_COCKPIT_HOME",dir.path().join("replay"))
            .status().unwrap();
        assert!(status.success());
        assert!(dir.path().join("replay/discovery-state.json").is_file());
    }

    #[test]
    #[ignore = "read-only local discovery audit"]
    fn real_discovery_audit() {
        let mut s = read_store().unwrap();
        let (traces, warning) = probe().unwrap();
        let stored = classify_store(&s, &load_rules().0);
        println!("audit desktop traces={} suggested={:?}", s.traces.len(), stored.iter().filter(|c| c.status == "pending" && c.executable && c.suggested)
            .map(|c| &c.name).collect::<Vec<_>>());
        println!("audit desktop recognized={:?}",stored.iter().filter(|c| c.status == "recognized" && c.executable).map(|c| &c.name).collect::<Vec<_>>());
        assert!(warning.is_empty());
        s.traces = traces;
        let candidates = classify_store(&s,&load_rules().0);
        for app in reg::apps() {
            let Some(path) = reg::resolve_exe(&app) else { continue };
            if !s.launchers.get(&app.id).is_some_and(|l| !valid_shortcut(l) && !valid_package_entry(l)) { continue; }
            let hits: Vec<_> = candidates.iter().filter(|c| c.status == "recognized" && c.executable
                && c.known_id.as_ref() == Some(&app.id) && trace_exe(&c.path).is_some()).collect();
            if let Some(c) = single_install(&hits).filter(|c| can_rebind(&s,&app,Some(&path),c)) {
                println!("audit rebind {}",app.id);
                s.launchers.insert(app.id,c.launch.clone());
            } else { println!("audit unresolved {}", app.id); }
        }
        let current = installed_products(&s);
        for app in reg::all_apps_raw() {
            let Some(p)=current.get(&app.id) else {continue};
            if let Some(label)=installed_label(&s,&app.id,Path::new(&p.path)) {
                assert_eq!(p.name,label);
                println!("verified label id={} sidebar={} inventory={}",app.id,app.name,label);
            }
        }
        let rejected = rejected_ids(&candidates, &reg::discovered());
        let stale: Vec<_> = current.values().filter(|p| p.is_agent() && rejected.contains(&p.id)).map(|p| &p.name).collect();
        println!("audit pending reclassification={stale:?}");
        let agents: Vec<_> = current.values().filter(|p| p.is_agent() && !rejected.contains(&p.id)).collect();
        println!("audit traces={} agents={} ids={:?}", s.traces.len(),agents.len(),agents.iter().map(|p| &p.id).collect::<Vec<_>>());
        println!("audit suggested={:?}", candidates.iter().filter(|c| c.status == "pending" && c.executable && c.suggested)
            .map(|c| &c.name).collect::<Vec<_>>());
        println!("audit recognized={:?}", candidates.iter().filter(|c| c.status == "recognized" && c.executable)
            .map(|c| &c.name).collect::<Vec<_>>());
        println!("audit newly inferred={:?}",candidates.iter().filter(|c| c.inferred && c.status=="recognized")
            .map(|c| (&c.name, &c.sources)).collect::<Vec<_>>());
        let mut keys = HashSet::new();
        for p in agents {
            assert!(keys.insert((crate::discover::norm_path(&p.path),s.launchers.get(&p.id))), "duplicate launch {}",p.id);
        }
    }

    #[test]
    fn parameterized_and_unidentified_launchers_cannot_take_direct_profile_arguments(){
        let path=std::env::temp_dir().join("example.exe");
        let app=crate::agent_capabilities::new_entry("auto-inventory-example".into(),"Example".into(),path.to_string_lossy().into_owned());
        let mut s=DiscoveryStore::default();
        assert!(!direct_from_store(&s,&app,&path));
        let t=ProgramTrace{path:path.to_string_lossy().into_owned(),executable:true,source:"registry".into(),..Default::default()};
        s.traces.push(t.clone());
        assert!(direct_from_store(&s,&app,&path));
        s.traces.push(ProgramTrace{name:"卸载 Example".into(),entry_key:"uninstall".into(),..t.clone()});
        assert!(direct_from_store(&s,&app,&path));
        s.traces.push(ProgramTrace{entry_key:"separate target".into(),..t});
        assert!(!direct_from_store(&s,&app,&path));
    }

    #[test]
    fn old_store_starts_without_product_baseline_and_keeps_choices() {
        let old: DiscoveryStore = serde_json::from_value(json!({"version":1,
            "decisions":{"id":"exclude"},"launchers":{"id":"old.lnk"}})).unwrap();
        assert!(old.products.is_none() && old.report.is_none());
        assert_eq!(old.decisions["id"], "exclude");
        assert_eq!(old.launchers["id"], "old.lnk");
    }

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
    fn prior_inferred_tool_is_reclassified_even_when_no_longer_an_agent() {
        let trace=ProgramTrace {source:"path".into(), name:"Orbit".into(), path:"D:/Tools/orbit.cmd".into(),
            manifest:"Automation CLI for AI agents".into(), executable:true, ..Default::default()};
        let (_, [_,id])=classifier::legacy_binding(&trace).unwrap();
        let mut store=DiscoveryStore {traces:vec![trace.clone()], ..Default::default()};
        migrate_legacy(&mut store, &HashSet::from([id.clone()]));
        let results=classify_store(&store,&RuleSet::default());
        assert!(rejected_ids(&results,&[]).contains(&id));
        let old=Products::from([(id.clone(), Product {id:id.clone(), name:trace.name, path:trace.path,
            hidden:false, extension_verified:false})]);
        let mut report=compare(Some(&old),&Products::new(),&HashSet::new());
        separate_reclassified(&mut report,&results);
        assert!(report.missing.is_empty());
        assert_eq!(report.reclassified[0].id,id);
        store.decisions.insert(id,"include".into());
        assert_eq!(classify_store(&store,&RuleSet::default())[0].status,"recognized");
    }

    #[test]
    fn legacy_ignore_survives_version_role_and_local_rule_changes() {
        let mut t=ProgramTrace{source:"registry".into(),name:"Orbit 1.0".into(),path:"D:/Orbit/1.0/Orbit.exe".into(),
            executable:true,publisher:"Orbit Corp".into(), ..Default::default()};
        let (stable,[old,_])=classifier::legacy_binding(&t).unwrap();
        let mut store=DiscoveryStore{traces:vec![t.clone()], ..Default::default()};
        store.decisions.insert(old.clone(),"exclude".into());
        migrate_legacy(&mut store,&HashSet::new());
        assert_eq!(store.aliases[&stable],old);
        t.name="Orbit 2.0".into(); t.path="D:/Orbit/2.0/Orbit.exe".into();
        t.description="AI Assistant".into();store.traces=vec![t];
        let rules=classifier::parse_rules(r#"{"version":1,"rules":[{"id":"orbit","category":"ai","match_exes":["orbit.exe"],"reason":"test"}]}"#).unwrap();
        for r in [RuleSet::default(),rules] {
            let c=classify_store(&store,&r);
            assert_eq!(c[0].id,old);
            assert_eq!(c[0].status,"excluded");
        }
        store.decisions.clear();
        assert!(classify_store(&store,&RuleSet::default())[0].inferred);
        store.traces[0].description.clear();
        let pending=classify_store(&store,&RuleSet::default());
        assert_eq!(pending[0].status,"pending");
        assert!(rejected_ids(&pending,&[]).contains(&old));
    }

    #[test]
    fn monitored_roots_require_an_explicit_existing_local_directory() {
        let d=tempfile::tempdir().unwrap();
        assert_eq!(validate_roots(&json!([d.path(),d.path()])).unwrap().len(),1);
        for invalid in [r"C:\",r"\\server\share",r"..\shared","relative",""] {
            assert!(validate_roots(&json!([invalid])).is_err());
        }
        assert!(validate_roots(&json!([])).unwrap().is_empty());
    }

    #[test]
    fn new_desktop_detected_by_independent_sources_without_registration() {
        let dir=tempfile::tempdir().unwrap();
        let exe=dir.path().join("Nebula.exe");
        fs::write(&exe,b"").unwrap();
        let mut store=DiscoveryStore::default();
        let mut line=json!({"name":"Nebula 1.0.0","path":exe,"publisher":"Example Labs",
            "description":"An AI coding assistant for developers","source":"registry"});
        let mut lines=line.to_string();
        line["source"]=json!("shortcut");
        line["name"]=json!("星云助手");
        lines.push('\n'); lines.push_str(&line.to_string());
        store.traces=software_probe::parse_probe(&lines,&BTreeMap::new()).unwrap().0;
        let cards=classifier::classify(&store.traces,&[],&RuleSet::default(),&store.decisions);
        assert_eq!(cards.len(),1);
        let card=&cards[0];
        assert!(card.inferred && card.known_id.is_none() && card.status=="recognized");
        let apps=apps_for(&cards,&HashSet::new(),&[]);
        assert_eq!(apps.len(),1);
        assert!(crate::agent_capabilities::resolve(&Value::Null,&apps[0].0).launch_only);
        store.decisions.insert(card.id.clone(),"exclude".into());
        store.traces.reverse();
        let ignored=classify_store(&store,&RuleSet::default());
        assert!(apps_for(&ignored,&HashSet::new(),&[]).is_empty());
        assert!(rejected_ids(&ignored,&[apps[0].0.clone()]).contains(&card.id));
        store.decisions.clear();
        assert_eq!(classify_store(&store,&RuleSet::default())[0].id,card.id);
    }

    #[test]
    fn new_cli_and_portable_agent_manifest_are_bound_to_the_program_and_do_not_run_it() {
        for (file, rel, source, manifest) in [
            ("Starfall.exe","resources/app","portable",json!({"productName":"Starfall","description":"大模型客户端","scripts":{"postinstall":"PRIVATE"}})),
            ("starfall.cmd","node_modules/starfall","path",json!({"name":"starfall","bin":{"starfall":"cli.js"},"description":"AI agent for the terminal","token":"PRIVATE"})),
        ] {
            let tmp=tempfile::tempdir().unwrap();
            let exe=tmp.path().join(file);
            fs::write(&exe,b"not a runnable program").unwrap();
            let pkg=tmp.path().join(rel);
            fs::create_dir_all(&pkg).unwrap();
            let metadata=pkg.join("package.json");
            fs::write(&metadata,manifest.to_string()).unwrap();
            let input=json!({"name":"Starfall","path":exe,"source":source,"publisher":"Example"}).to_string();
            let read=||software_probe::parse_probe(&input,&BTreeMap::new()).unwrap().0;
            if file.ends_with(".cmd") {
                fs::write(&exe,br#""%dp0%\node_modules\starfall\cli.js" %*"#).unwrap();
                assert!(read()[0].manifest.is_empty(), "missing bin script");
                fs::write(pkg.join("cli.js"),b"fixture").unwrap();
            }
            let found=read();
            assert!(!serde_json::to_string(&found).unwrap().contains("PRIVATE"));
            let classify=|t:&[ProgramTrace]|classifier::classify(t,&[],&RuleSet::default(),&BTreeMap::new());
            let c=classify(&found);
            assert!(c[0].inferred && c[0].status=="recognized");
            fs::write(metadata,br#"{"name":"other","description":"AI agent","bin":{"other":"test"}}"#).unwrap();
            assert_eq!(classify(&read())[0].status,"pending");
        }
    }

    #[test]
    fn officeplus_reclaims_launcher_only_not_installer_or_host() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OfficePLUSAgent");
        fs::create_dir_all(root.join("launcher")).unwrap();
        for name in ["Uninst.exe","officeplus-agent-bootstrapper.exe","node.exe"] {
            fs::write(root.join(name),b"x").unwrap();
        }
        let line = json!({"source":"registry","name":"OfficePLUS Agent","path":root}).to_string();
        assert!(!parse_probe(&line).unwrap().0[0].executable);
        let launcher = root.join("launcher/OfficePLUS.AgentLauncher.exe");
        fs::write(&launcher,b"x").unwrap();
        let mut traces = parse_probe(&line).unwrap().0;
        traces.push(ProgramTrace { source:"shortcut".into(),name:"OfficePLUS AI Assistant".into(),executable:true,
            path:root.join("officeplus-agent-bootstrapper.exe").to_string_lossy().into_owned(), ..Default::default() });
        let cards = classify_store(&DiscoveryStore { traces,..Default::default() },&RuleSet::default());
        assert_eq!(cards.iter().filter(|c| c.status == "recognized").count(),1);
        assert!(cards.iter().any(|c| c.known_id.as_deref() == Some("officeplus-agent") && Path::new(&c.path) == launcher));
        assert!(cards.iter().any(|c| c.status == "excluded" && c.path.ends_with("bootstrapper.exe")));
        let app = reg::apps().into_iter().find(|a| a.id == "officeplus-agent").unwrap();
        assert!(!app.isolatable && app.profile.is_none());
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

    /// 同一 exe 的两种叫法（注册表 "Coze 1.1.53" + 快捷方式「扣子」）算**一份安装**，
    /// 内置条目该被认回本机路径；真有两份安装（不同目录）时仍然拒绝自动挑一个。
    #[test]
    fn same_exe_under_two_names_is_one_install_but_two_paths_is_not() {
        let exe = r"D:\Apps\Coze\Coze.exe";
        let card = |name: &str, path: &str| Candidate {
            id: format!("auto-inventory-{name}"), name: name.into(), path: path.into(),
            launch: String::new(), entry_key: String::new(), description: String::new(),
            publisher: String::new(), package_id: String::new(), sources: vec!["registry".into()],
            status: "recognized".into(), decision: String::new(), reasons: vec![],
            known_id: Some("coze".into()), inferred:false, suggested:false, executable: true,
        };
        let one = [card("Coze 1.1.53", exe), card("扣子", exe)];
        let refs: Vec<&Candidate> = one.iter().collect();
        // 同路径多张卡算一份安装；挑哪张按显示名排序（"Coze 1.1.53" 在前），结果可复现。
        assert_eq!(single_install(&refs).map(|c| c.name.as_str()), Some("Coze 1.1.53"));

        let two = [card("Coze 1.1.53", exe), card("扣子", r"E:\Portable\Coze\Coze.exe")];
        let refs: Vec<&Candidate> = two.iter().collect();
        assert!(single_install(&refs).is_none(), "两处安装不能替用户挑一个");
        let mut other = card("扣子", exe);
        other.entry_key = "another".into();
        assert!(single_install(&[&one[0], &other]).is_none(), "共用宿主的不同入口不可随意选择");
    }

    #[test]
    fn shortcut_paths_with_spaces_are_preserved_opaque_and_shared_entries_stay_distinct() {        let host = r"C:\Program Files\Vendor\host.exe";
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

    // ---- 旧条目在新版路径下自动迁移（自升级换版本目录） ----

    fn app_with_exe(id: &str, name: &str, exe: &str) -> AppDef {
        crate::agent_capabilities::new_entry(id.into(), name.into(), exe.into())
    }

    #[test]
    fn successor_only_when_old_exe_is_gone_and_new_host_is_unique() {
        let dir = tempfile::tempdir().unwrap();
        let old_exe = dir.path().join("HyperConnect/2.0.5.610/hyperConnect.exe");
        let new_exe = dir.path().join("HyperConnect/2.0.6.644/hyperConnect.exe");
        fs::create_dir_all(old_exe.parent().unwrap()).unwrap();
        fs::create_dir_all(new_exe.parent().unwrap()).unwrap();
        fs::write(&old_exe, b"old").unwrap();
        fs::write(&new_exe, b"new").unwrap();
        let old = app_with_exe("auto-超级小爱", "超级小爱", old_exe.to_string_lossy().as_ref());
        let new = app_with_exe("auto-inventory-new", "超级小爱", new_exe.to_string_lossy().as_ref());

        // 旧 exe 还在：不迁移（只是快捷方式丢了之类的场景）。
        let same = successor_migrations(&[old.clone()], &[new.clone()]);
        assert!(same.is_empty(), "旧 exe 仍在时不能把两条并成一条");

        // 旧 exe 被升级删掉：唯一的新宿主条目接替。
        fs::remove_file(&old_exe).unwrap();
        let moves = successor_migrations(&[old.clone()], &[new.clone()]);
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].0, "auto-超级小爱");
        assert_eq!(moves[0].1, "auto-inventory-new");

        // 同一宿主出现两个新候选：歧义，不迁。
        let twin = app_with_exe("auto-inventory-twin", "超级小爱", new_exe.to_string_lossy().as_ref());
        assert!(successor_migrations(&[old.clone()], &[new.clone(), twin]).is_empty());
        // 新候选 exe 本身不存在（没落地）也不迁。
        let ghost = app_with_exe("auto-inventory-ghost", "超级小爱", dir.path().join("HyperConnect/9.9.9/hyperConnect.exe").to_string_lossy().as_ref());
        assert!(successor_migrations(&[old], &[ghost]).is_empty());
    }

    #[test]
    fn config_ids_follow_the_new_entry_in_place() {
        let mut cfg = json!({
            "settings": { "app_order": ["workbuddy", "auto-超级小爱", "coze", "auto-超级小爱"] },
            "hidden": ["auto-超级小爱", "auto-other"],
            "swaps": { "auto-超级小爱": { "instance": "你鸭神永远是你鸭神" }, "traework-cn": {} },
            "app_caps": { "auto-超级小爱": false },
        });
        assert!(migrate_config_ids(&mut cfg, "auto-超级小爱", "auto-inventory-new"));
        assert_eq!(cfg["settings"]["app_order"], json!(["workbuddy", "auto-inventory-new", "coze"]));
        assert_eq!(cfg["hidden"], json!(["auto-inventory-new", "auto-other"]));
        assert!(cfg["swaps"].get("auto-超级小爱").is_none());
        assert_eq!(cfg["swaps"]["auto-inventory-new"]["instance"], "你鸭神永远是你鸭神");
        assert_eq!(cfg["swaps"]["traework-cn"], json!({}));
        assert_eq!(cfg["app_caps"]["auto-inventory-new"], json!(false));
        // 再跑一遍是幂等的。
        assert!(!migrate_config_ids(&mut cfg, "auto-超级小爱", "auto-inventory-new"));
        // 没出现过的 id 不动。
        assert!(!migrate_config_ids(&mut cfg, "auto-never", "auto-other"));
    }

    #[test]
    fn instance_cards_move_and_rewrite_app_without_overwriting_existing() {
        let base = tempfile::tempdir().unwrap();
        let old_dir = base.path().join("instances/auto-超级小爱");
        let new_dir = base.path().join("instances/auto-inventory-new");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("甲.json"), json!({"app":"auto-超级小爱","name":"甲","quota_user_id":"1"}).to_string()).unwrap();
        fs::write(old_dir.join("乙.json"), json!({"app":"auto-超级小爱","name":"乙"}).to_string()).unwrap();
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(new_dir.join("乙.json"), json!({"app":"auto-inventory-new","name":"乙","keep":true}).to_string()).unwrap();

        let moved = migrate_instances_in(base.path(), "auto-超级小爱", "auto-inventory-new").unwrap();
        assert_eq!(moved, 1, "目标已有同名卡的乙不覆盖");
        let card: Value = serde_json::from_str(&fs::read_to_string(new_dir.join("甲.json")).unwrap()).unwrap();
        assert_eq!(card["app"], "auto-inventory-new");
        assert_eq!(card["quota_user_id"], "1");
        assert!(old_dir.join("甲.json").exists() == false, "旧卡已移走");
        assert!(old_dir.join("乙.json").exists(), "乙因冲突留在旧目录");
        assert!(!old_dir.exists() == false, "旧目录还有冲突卡，不能删");
        let kept: Value = serde_json::from_str(&fs::read_to_string(new_dir.join("乙.json")).unwrap()).unwrap();
        assert_eq!(kept["keep"], true, "目标原卡内容保留");
        assert_eq!(kept["app"], "auto-inventory-new");
    }

    #[test]
    fn instance_dir_is_removed_only_after_all_cards_moved() {
        let base = tempfile::tempdir().unwrap();
        let old_dir = base.path().join("instances/auto-old");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("甲.json"), json!({"app":"auto-old","name":"甲"}).to_string()).unwrap();
        let moved = migrate_instances_in(base.path(), "auto-old", "auto-new").unwrap();
        assert_eq!(moved, 1);
        assert!(!old_dir.exists(), "搬空后旧目录移除");
        let card: Value = serde_json::from_str(&fs::read_to_string(base.path().join("instances/auto-new/甲.json")).unwrap()).unwrap();
        assert_eq!(card["app"], "auto-new");
    }
}
