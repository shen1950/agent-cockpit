use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

fn default_version() -> u32 {
    1
}

pub use crate::software_probe::ProgramTrace;
#[path = "agent_evidence.rs"]
mod evidence;

#[derive(Clone, Debug)]
pub struct KnownProduct {
    pub id: String,
    pub name: String,
    pub exe_names: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub path: String,
    pub launch: String,
    pub entry_key: String,
    pub description: String,
    pub publisher: String,
    pub package_id: String,
    pub sources: Vec<String>,
    pub status: String,
    pub decision: String,
    pub reasons: Vec<String>,
    pub known_id: Option<String>,
    pub suggested: bool,
    #[serde(default)]
    pub inferred: bool,
    pub executable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FingerprintRule {
    pub id: String,
    pub match_names: Vec<String>,
    pub match_exes: Vec<String>,
    pub match_packages: Vec<String>,
    pub publisher_contains: Option<String>,
    pub category: String,
    pub reason: String,
}

impl Default for FingerprintRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            match_names: Vec::new(),
            match_exes: Vec::new(),
            match_packages: Vec::new(),
            publisher_contains: None,
            category: String::new(),
            reason: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleSet {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub rules: Vec<FingerprintRule>,
}

impl Default for RuleSet {
    fn default() -> Self {
        Self { version: 1, rules: Vec::new() }
    }
}

fn validate_values(values: &mut [String], field: &str, label: &str) -> Result<(), String> {
    if values.len() > 512 {
        return Err(format!("{label}的 {field} 数量不能超过 512"));
    }
    for value in values {
        *value = value.trim().to_string();
        if value.is_empty() || value.len() > 256 {
            return Err(format!("{label}的 {field} 项不能为空且不能超过 256 字节"));
        }
        if field == "match_exes" && (value.contains('/') || value.contains('\\')) {
            return Err(format!("{label}的 match_exes 只能填写 exe 文件名，不能填写路径"));
        }
    }
    Ok(())
}

pub fn parse_rules(text: &str) -> Result<RuleSet, String> {
    const MAX_TEXT: usize = 256 * 1024;
    if text.len() > MAX_TEXT {
        return Err(format!("规则文本过长（最多 {MAX_TEXT} 字节）"));
    }
    let mut set: RuleSet = serde_json::from_str(text).map_err(|e| format!("规则 JSON 格式错误：{e}"))?;
    if set.version != 1 {
        return Err(format!("不支持规则版本 {}，仅支持版本 1", set.version));
    }
    if set.rules.len() > 512 {
        return Err("规则数量不能超过 512".into());
    }
    let mut ids = BTreeSet::new();
    for (i, rule) in set.rules.iter_mut().enumerate() {
        let label = format!("第 {} 条规则", i + 1);
        rule.id = rule.id.trim().to_string();
        rule.reason = rule.reason.trim().to_string();
        if rule.id.is_empty() || rule.id.len() > 128 {
            return Err(format!("{label}的 id 不能为空且不能超过 128 字节"));
        }
        if !ids.insert(rule.id.to_lowercase()) {
            return Err(format!("规则 id 重复：{}", rule.id));
        }
        if !matches!(rule.category.as_str(), "ai" | "exclude") {
            return Err(format!("{label}的 category 必须是 ai 或 exclude"));
        }
        if rule.reason.is_empty() || rule.reason.len() > 1024 {
            return Err(format!("{label}的 reason 不能为空且不能超过 1024 字节"));
        }
        validate_values(&mut rule.match_names, "match_names", &label)?;
        validate_values(&mut rule.match_exes, "match_exes", &label)?;
        validate_values(&mut rule.match_packages, "match_packages", &label)?;
        if let Some(publisher) = rule.publisher_contains.as_mut() {
            *publisher = publisher.trim().to_string();
            if publisher.is_empty() || publisher.len() > 256 {
                return Err(format!("{label}的 publisher_contains 不能为空且不能超过 256 字节"));
            }
        }
        if rule.match_names.is_empty() && rule.match_exes.is_empty() && rule.match_packages.is_empty() {
            return Err(format!("{label}必须至少包含一个名称、exe 或 package 身份匹配项"));
        }
    }
    Ok(set)
}

pub fn bundled_rules() -> RuleSet {
    parse_rules(include_str!("discovery_fingerprints.json")).expect("bundled discovery rules must be valid")
}

fn compact(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}
fn lower(value: &str) -> String {
    value.trim().to_lowercase()
}
fn leaf(value: &str) -> &str {
    value.rsplit(|c| c == '/' || c == '\\').next().unwrap_or(value)
}
fn target(command: &str) -> &str {
    let value = command.trim();
    if let Some(quoted) = value.strip_prefix('"') {
        quoted.split_once('"').map(|(path, _)| path).unwrap_or(quoted)
    } else {
        value.split_whitespace().next().unwrap_or(value)
    }
}
fn exe_names(trace: &ProgramTrace) -> Vec<String> {
    [trace.path.as_str(), target(&trace.launch)].into_iter().filter(|s| !s.trim().is_empty()).map(|s| lower(leaf(s))).collect()
}
pub(crate) fn generic_exe(value: &str) -> bool {
    matches!(
        lower(leaf(value)).as_str(),
        "code.exe" | "hyperconnect.exe" | "launcher.exe" | "update.exe" | "updater.exe" | "uninstall.exe" | "uninstaller.exe" | "setup.exe" | "installer.exe" | "helper.exe" | "electron.exe" | "crashpad_handler.exe"
    )
}

pub(crate) fn maintenance_entry(name: &str, path: &str) -> bool {
    fn marked(value: &str) -> bool {
        let tokens: Vec<String> = value.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|s| !s.is_empty()).map(str::to_string).collect();
        let english = tokens.iter().any(|t| {
            matches!(
                t.as_str(),
                "uninstall" | "uninstaller" | "uninst" | "updater" | "update" | "installer" | "install" | "setup" | "repair" | "maintenance" | "crashreporter" | "crashpad"
            ) || t.starts_with("uninstall")
                || t.starts_with("uninst")
                || t.strip_prefix("unins").is_some_and(|tail| tail.chars().all(|c| c.is_ascii_digit()))
                || t.ends_with("updater")
                || t.ends_with("installer")
                || t == "bootstrapper"
        });
        english || ["卸载", "更新程序", "更新服务", "更新器", "安装程序", "安装向导", "修复工具", "辅助程序"].iter().any(|word| value.contains(word))
    }
    marked(name) || marked(leaf(path))
}

// 显示名可以任意改。名称只能消除同名主程序的歧义，不能把浏览器、
// 图标、分享目标或另一个产品的程序路径写进内置配置。
pub(crate) fn known_match(trace: &ProgramTrace, known: &[KnownProduct]) -> Option<(String, String)> {
    if !trace.executable { return None; }
    let exe = lower(leaf(&trace.path));
    let name = compact(&strip_version(&trace.name));
    let hits: Vec<_> = known.iter().filter(|p| {
        p.exe_names.iter().any(|expected| lower(leaf(expected)) == exe)
            || matches!((p.id.as_str(), exe.as_str()),
                ("qoder", "qoder launcher.exe") | ("qoder-cn", "qoder cn launcher.exe"))
    }).collect();
    if exe == "claude.exe" && trace.source == "package-entry"
        && trace.package_id.eq_ignore_ascii_case("Claude_pzs8sxrjxfjjc")
        && hits.iter().any(|p| p.id == "claude-desktop") {
        return Some(("claude-desktop".into(), "匹配 Claude 桌面版安装包".into()));
    }
    let exact: Vec<_> = hits.iter().filter(|p| compact(&p.name) == name).collect();
    if exact.len() == 1 {
        return Some((exact[0].id.clone(), "名称和启动程序均匹配".into()));
    }
    if hits.len() == 1 && !generic_exe(&exe) {
        return Some((hits[0].id.clone(), "匹配产品专用启动程序".into()));
    }
    None
}

fn rule_matches(rule: &FingerprintRule, trace: &ProgramTrace) -> bool {
    if rule.match_names.is_empty() && rule.match_exes.is_empty() && rule.match_packages.is_empty() {
        return false;
    }
    let names = rule.match_names.is_empty() || rule.match_names.iter().any(|n| compact(n) == compact(&trace.name));
    let exes = rule.match_exes.is_empty()
        || (trace.executable
            && rule.match_exes.iter().any(|n| {
                let expected = lower(leaf(n));
                !expected.is_empty() && exe_names(trace).iter().any(|e| e == &expected)
            }));
    let packages = rule.match_packages.is_empty() || rule.match_packages.iter().any(|p| lower(p) == lower(&trace.package_id));
    let publisher = rule.publisher_contains.as_ref().map_or(true, |p| !p.is_empty() && trace.publisher.to_lowercase().contains(&p.to_lowercase()));
    names && exes && packages && publisher
}

fn ai_semantics(trace: &ProgramTrace) -> bool {
    // 只影响建议列表。命令行的 ssh-agent、脚本宿主等仍可在全部线索中查找。
    let exe = lower(leaf(&trace.path));
    if matches!(exe.as_str(), "wscript.exe" | "cscript.exe" | "cmd.exe" | "powershell.exe" |
        "pwsh.exe" | "agent-browser.cmd" | "agent-browser.exe" | "ssh-agent.exe" | "start-ssh-agent.cmd") {
        return false;
    }
    let path = lower(&trace.path).replace('\\', "/");
    if matches!(exe.as_str(),"codex-shared-resume.exe"|"codex_shared_resume.exe") { return false; }
    if path.contains("/target/debug/deps/") && (exe.starts_with("agent_cockpit-") || exe.starts_with("codex_shared_resume-")) {
        return false;
    }
    if (exe == "copilot.exe" && path.ends_with("/copilot-shim/copilot.exe"))
        || (trace.source == "process" && matches!(exe.as_str(), "workbuddyai-app.exe" | "workbuddy-app.exe")) {
        return false;
    }
    // 名称是建议的依据，不能单独授予自动收录或账号管理能力。
    if matches!(compact(&strip_version(&trace.name)).as_str(),
        "ollama" | "cherrystudio" | "lmstudio" | "kimi" | "gemini" | "chatbox" | "aider" |
        "openclaw" | "anythingllm" | "perplexity" | "comfyui" | "腾讯元宝" | "文心一言") {
        return true;
    }
    let text = format!("{} {} {} {}", trace.name, trace.description, trace.publisher, trace.package_id).to_lowercase();
    let compact_text = compact(&text);
    ["人工智能", "大模型", "语言模型", "智能体", "智能助手", "ai助手", "ai智能体", "large language model", "machine learning"]
        .iter()
        .any(|s| compact_text.contains(&compact(s)))
        || text.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| matches!(t, "ai" | "llm" | "agent" | "copilot"))
}

pub(super) fn stable_path(path: &str) -> String {
    let normalized = path.trim().replace('\\', "/").to_lowercase();
    let parts: Vec<&str> = normalized.split('/').collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let version = i < last && part.split('.').count() > 1 && part.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()));
            if version {
                "{version}"
            } else {
                *part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
        .trim_end_matches('/')
        .to_string()
}
fn path_key(trace: &ProgramTrace) -> String {
    stable_path(if trace.path.trim().is_empty() { target(&trace.launch) } else { &trace.path })
}
fn fnv1a64(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.as_bytes() {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}
fn launch_signature(trace: &ProgramTrace) -> Option<String> {
    let value = trace.launch.trim();
    let args = if value.starts_with('"') {
        value.split_once('"').and_then(|(_, rest)| rest.split_once('"').map(|(_, args)| args))
    } else if !trace.path.is_empty() && value.to_lowercase().starts_with(&trace.path.to_lowercase()) {
        value.get(trace.path.len()..)
    } else {
        value.find(char::is_whitespace).map(|i| &value[i..])
    }?
    .trim();
    (!args.is_empty()).then(|| format!("args-{}", fnv1a64(&args.to_lowercase())))
}
fn effective_entry(trace: &ProgramTrace, explicit: &BTreeSet<String>, signatures: &BTreeSet<String>) -> (String, String) {
    let key = trace.entry_key.trim();
    if !key.is_empty() {
        return (format!("entry:{}", key.to_lowercase()), key.to_string());
    }
    if explicit.len() == 1 && signatures.iter().all(String::is_empty) {
        let key = explicit.iter().next().unwrap();
        return (format!("entry:{key}"), key.clone());
    }
    if explicit.is_empty() && signatures.len() <= 1 {
        if let Some(key) = launch_signature(trace) {
            return (format!("entry:{key}"), key);
        }
        return ("entry:".into(), String::new());
    }
    let key = launch_signature(trace).unwrap_or_default();
    (format!("unkeyed:{key}"), key)
}

fn classify_one(trace: &ProgramTrace, known: &[KnownProduct], rules: &RuleSet) -> (&'static str, Option<String>, String) {
    let exe = lower(leaf(&trace.path));
    if matches!(exe.as_str(), "agentcockpit.exe" | "agent-cockpit.exe") {
        return ("safety", None, "驾驶舱自身".into());
    }
    if trace.source == "shortcut" && matches!(exe.as_str(),
        "firefox.exe" | "chrome.exe" | "msedge.exe" | "brave.exe" | "opera.exe") {
        return ("safety", None, "浏览器快捷方式，无法确认本机客户端".into());
    }
    if exe.ends_with("sharetarget.exe") || maintenance_entry(&trace.name, &trace.path)
        || (!trace.launch.is_empty() && maintenance_entry("", target(&trace.launch))) {
        return ("safety", None, "辅助安装、卸载、更新或维护组件".into());
    }
    if let Some((id, reason)) = known_match(trace, known) {
        return ("known", Some(id), reason);
    }
    let matched: Vec<&FingerprintRule> = rules.rules.iter().filter(|r| rule_matches(r, trace)).collect();
    if let Some(rule) = matched.iter().find(|r| r.category == "exclude") {
        return ("rule-exclude", None, format!("本地规则 {}：{}", rule.id, rule.reason));
    }
    if let Some(rule) = matched.first() {
        return ("rule-ai", None, format!("本地规则 {}：{}", rule.id, rule.reason));
    }
    if ai_semantics(trace) {
        ("pending", None, "名称或说明含 AI 相关词，请确认是否收录".into())
    } else {
        ("pending", None, "未匹配已知 Agent".into())
    }
}
fn rank(kind: &str) -> u8 {
    match kind {
        "safety" => 4,
        "known" => 3,
        "rule-exclude" | "rule-ai" => 2,
        _ => 1,
    }
}

/// 注册表 DisplayName 普遍自带版本号（"Coze 1.1.53"、"ZCode 4.2.0"），
/// 版本一升名字就变。只剥**末尾那个纯数字点分**的词，别的一概不动。
pub(super) fn strip_version(name: &str) -> String {
    let trimmed = name.trim();
    if let Some((head, tail)) = trimmed.rsplit_once(' ') {
        let tail = tail.trim_start_matches(['v', 'V']);
        let versionish = tail.contains('.')
            && tail.chars().next().is_some_and(|c| c.is_ascii_digit())
            && tail.chars().all(|c| c.is_ascii_digit() || c == '.');
        if versionish && !head.trim().is_empty() {
            return head.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// 一张卡显示什么名字。
/// - 命中产品时使用登记表的规范名，避免同一款产品显示为「扣子」和 "Coze"。
/// - 没有产品归属的条目（待确认/未知软件）保持原样，不替用户改名字；
///   只把注册表那种"名字 = exe 名 + 版本号"的尾巴剥掉。
fn group_name(traces: &[&ProgramTrace], owner: Option<&str>, known: &[KnownProduct]) -> String {
    let first = traces.first().map(|t| t.name.clone()).unwrap_or_default();
    match owner.and_then(|id| known.iter().find(|p| p.id == id)) {
        Some(product) if !product.name.trim().is_empty() => product.name.clone(),
        _ => strip_version(&first),
    }
}

fn dedicated(t:&ProgramTrace) -> bool {
    t.executable && !generic_exe(&t.path)
        && !matches!(lower(leaf(&t.path)).as_str(),"cmd.exe"|"wscript.exe"|"cscript.exe"|"node.exe"|
            "powershell.exe"|"pwsh.exe"|"python.exe"|"pythonw.exe"|"java.exe"|"javaw.exe"|"explorer.exe")
}

// 读取旧快照时，以旧名称和原始参数摘要还原旧 id。保留账号引用和手动决定。
pub(super) fn legacy_binding(t:&ProgramTrace) -> Option<(String,[String; 2])> {
    if !dedicated(t) || maintenance_entry(&t.name,&t.path) {return None;}
    let path=path_key(t);
    let entry=format!("entry:{}",lower(&t.entry_key));
    let id=|group:&str| format!("auto-inventory-{}",fnv1a64(&format!("{group}\0{path}\0{entry}")));
    let group=if t.entry_key.is_empty() {"program"} else {"program-entry"};
    // 早期自动识别版单独以 inferred 分组。即使新证据已不足，也要能找回那次登记。
    Some((id(group),[id(&format!("name:{}",compact(&t.name))), id("inferred")]))
}

// 由分类结果直接决定归属。不同来源的别名与版本号不再分裂已知产品。
pub fn classify(traces: &[ProgramTrace], known: &[KnownProduct], rules: &RuleSet, decisions: &BTreeMap<String, String>) -> Vec<Candidate> {
    // 分组第一维是**产品身份**：被内置产品认领、且名字证据成立的线索按产品 id 归并，
    // 专用程序按路径和入口归并，共享宿主另看显示名。只按名字归并会让同一个程序的两种叫法各生成一张卡：注册表的
    // "Coze 1.1.53"（DisplayName 自带版本号）和开始菜单的 "扣子" 指向同一个 Coze.exe，
    // 却是两张卡；而且下次升到 1.1.54 名字这一维又对不上，会再冒一张。
    // 安全排除不参与产品归并——"卸载豆包" 也指向 Doubao.exe，一旦被产品吞掉，
    // rank 更高的 safety 会把整个产品拖成 excluded。
    // 版本归一只用于单一安装的跨次匹配。多版本同时存在，证据必须落在各自真实路径。
    let mut paths:BTreeMap<String,BTreeSet<String>>=BTreeMap::new();
    for t in traces.iter().filter(|t|t.executable) {
        paths.entry(path_key(t)).or_default().insert(evidence::key(t).0);
    }
    let verdicts: Vec<_> = traces.iter().map(|t| classify_one(t,known,rules)).collect();
    let reserved: BTreeSet<_> = traces.iter().zip(&verdicts)
        .filter(|(_,v)| matches!(v.0,"known"|"rule-exclude"|"rule-ai"|"safety"))
        .map(|(t,_)| evidence::key(t)).collect();
    let findings = evidence::assess(traces.iter().zip(&verdicts)
        .filter(|(_,v)| v.0 == "pending").map(|(t,_)| t)
        .filter(|t| !reserved.contains(&evidence::key(t))));
    let mut bases: BTreeMap<(String, String), Vec<(&ProgramTrace, Option<String>)>> = BTreeMap::new();
    for (trace, (kind,owner,_)) in traces.iter().zip(verdicts) {
        let key = match &owner {
            Some(id) => format!("known:{id}"),
            None if kind != "safety" && dedicated(trace) => "program".to_string(),
            None => format!("name:{}", compact(&trace.name)),
        };
        // 无参数的独立启动器与有参数的入口分组；不同产品名不会改变人工决定。
        let key = if key=="program" && !trace.entry_key.is_empty() { "program-entry".into() } else { key };
        let mut path=path_key(trace);
        if paths.get(&path).is_some_and(|v|v.len()>1) {path=evidence::key(trace).0;}
        bases.entry((key,path)).or_default().push((trace, owner));
    }
    let mut groups: BTreeMap<(String, String, String), Vec<(&ProgramTrace, String, Option<String>)>> = BTreeMap::new();
    for ((name, path), entries) in bases {
        // 入口这一维**照旧**参与分组：共享宿主的两条不同快捷方式（不同参数）
        // 仍然各算一张卡，这条规则不受本次改动影响。变的只有第一维——
        // 对已知产品来说它是产品身份，而不是某个来源恰好写出来的名字。
        let traces: Vec<&ProgramTrace> = entries.iter().map(|(t, _)| *t).collect();
        let explicit: BTreeSet<String> = traces.iter().map(|t| t.entry_key.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        let signatures: BTreeSet<String> = traces.iter().filter(|t| t.entry_key.trim().is_empty()).map(|t| launch_signature(t).unwrap_or_default()).collect();
        for (trace, owner) in entries {
            let (group, value) = effective_entry(trace, &explicit, &signatures);
            groups.entry((name.clone(), path.clone(), group)).or_default().push((trace, value, owner));
        }
    }

    let mut result = Vec::with_capacity(groups.len());
    for ((name_key, path_key, entry_group), mut traces) in groups {
        traces.sort_by_key(|(t, _, _)| (t.name.to_lowercase(), t.path.to_lowercase(), t.launch.to_lowercase(), t.source.to_lowercase()));
        let owner = traces.iter().find_map(|(_, _, owner)| owner.clone());
        let display = group_name(&traces.iter().map(|(t, _, _)| *t).collect::<Vec<_>>(), owner.as_deref(), known);
        let entry_key = traces.iter().map(|(_, k, _)| k.clone()).find(|k| !k.is_empty()).unwrap_or_default();
        let id = format!("auto-inventory-{}", fnv1a64(&format!("{name_key}\0{path_key}\0{}", entry_group.to_lowercase())));
        let (mut best, mut known_id, mut reasons, mut sources, mut executable) = ("pending", None, BTreeSet::new(), BTreeSet::new(), false);
        for (trace, _, _) in &traces {
            if !trace.source.trim().is_empty() {
                sources.insert(trace.source.trim().to_string());
            }
            executable |= trace.executable;
            let (kind, known, reason) = classify_one(trace, known, rules);
            reasons.insert(reason);
            if rank(kind) > rank(best) || (rank(kind) == rank(best) && kind == "rule-exclude") {
                best = kind;
                known_id = known;
            }
        }
        let finding = traces.iter().find_map(|(t,_,_)| findings.get(&evidence::key(t)));
        let inferred = best == "pending" && finding.is_some_and(|f| f.auto);
        if best == "pending" {
            if let Some(f) = finding {
                reasons.remove("未匹配已知 Agent");
                reasons.remove("名称或说明含 AI 相关词，请确认是否收录");
                reasons.insert(f.reason.into());
            }
        }
        let suggested = !inferred && best == "pending" && executable
            && finding.map_or_else(|| traces.iter().any(|(t, _, _)| ai_semantics(t)),|f| !f.blocked);
        let safe = best == "safety";
        let mut status = match best {
            "safety" | "rule-exclude" => "excluded",
            "known" | "rule-ai" if executable => "recognized",
            "pending" if inferred => "recognized",
            _ => "pending",
        }
        .to_string();
        let decision = decisions.get(&id).map(|d| d.trim().to_lowercase()).filter(|d| matches!(d.as_str(), "include" | "exclude")).unwrap_or_default();
        if !safe {
            match decision.as_str() {
                "include" => {
                    status = "recognized".into();
                    reasons.insert("人工确认纳入".into());
                }
                "exclude" => {
                    status = "excluded".into();
                    reasons.insert("人工确认排除".into());
                }
                _ => {}
            }
        } else if decision == "include" {
            reasons.insert("安全排除优先于人工纳入".into());
        }
        let path = traces
            .iter()
            .map(|(t, _, _)| if t.path.trim().is_empty() { target(&t.launch).to_string() } else { t.path.clone() })
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default();
        let launch = traces
            .iter()
            .map(|(t, _, _)| {
                if !t.path.is_empty() && t.launch.to_lowercase().starts_with(&t.path.to_lowercase()) {
                    t.path.clone()
                } else {
                    target(&t.launch).to_string()
                }
            })
            .find(|s| !s.trim().is_empty())
            .unwrap_or_else(|| path.clone());
        let description = traces.iter().map(|(t, _, _)| t.description.clone()).find(|s| !s.trim().is_empty()).unwrap_or_default();
        let publisher = traces.iter().map(|(t, _, _)| t.publisher.clone()).find(|s| !s.trim().is_empty()).unwrap_or_default();
        let package_id = traces.iter().map(|(t, _, _)| t.package_id.clone()).find(|s| !s.trim().is_empty()).unwrap_or_default();
        result.push(Candidate {
            id,
            name: display,
            path,
            launch,
            entry_key,
            description,
            publisher,
            package_id,
            sources: sources.into_iter().collect(),
            status,
            decision,
            reasons: reasons.into_iter().collect(),
            known_id,
            suggested,
            inferred,
            executable,
        });
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trace(name: &str, path: &str) -> ProgramTrace {
        ProgramTrace {
            name: name.into(),
            path: path.into(),
            source: "test".into(),
            executable: true,
            ..Default::default()
        }
    }
    fn rules(text: &str) -> RuleSet {
        parse_rules(&format!("{{\"version\":1,\"rules\":[{text}]}}")).unwrap()
    }

    #[test]
    fn sidebar_examples_do_not_create_phantom_products() {
        let known = vec![
            KnownProduct { id:"chat".into(), name:"ChatGPT".into(), exe_names:vec!["ChatGPT.exe".into()] },
            KnownProduct { id:"wb".into(), name:"WorkBuddy".into(), exe_names:vec!["WorkBuddy.exe".into()] },
            KnownProduct { id:"doubao".into(), name:"豆包".into(), exe_names:vec!["Doubao.exe".into()] },
        ];
        let mut shortcut = trace("Chatgpt", "D:/Browser/firefox.exe");
        shortcut.source = "shortcut".into();
        let mut icon = trace("豆包", "D:/Doubao/icon.ico");
        icon.executable = false;
        let items = classify(&[
            shortcut, trace("ChatGPT", "C:/Store/ChatGPT.exe"),
            trace("WorkBuddy", "C:/Store/WorkBuddyShareTarget.exe"), trace("WorkBuddy 5.12", "D:/WorkBuddy.exe"),
            trace("豆包", "D:/Doubao/Doubao.exe"), icon, trace("驾驶舱", "D:/AgentCockpit.exe"),
        ], &known, &RuleSet::default(), &BTreeMap::new());
        assert_eq!(items.iter().filter(|c| c.status == "recognized").count(), 3);
        assert!(items.iter().any(|c| c.path.ends_with("firefox.exe") && c.status == "excluded"));
        assert!(items.iter().filter(|c| c.known_id.is_some()).all(|c| c.executable && !c.path.contains("firefox")));
    }

    #[test]
    fn two_live_versions_never_borrow_each_others_evidence() {
        let mut old=trace("Orbit","D:/Orbit/1.0/Orbit.exe");
        old.source="registry".into();
        let live=ProgramTrace{path:"D:/Orbit/2.0/Orbit.exe".into(),publisher:"Orbit".into(),
            description:"AI coding agent".into(),..old.clone()};
        let cards=classify(&[old,live],&[],&RuleSet::default(),&BTreeMap::new());
        assert_eq!(cards.len(),2);
        assert!(cards.iter().any(|c| c.path.contains("2.0") && c.inferred));
        assert!(cards.iter().any(|c| c.path.contains("1.0") && c.status=="pending"));
    }

    #[test]
    fn software_for_agents_and_script_hosts_are_not_agents() {
        let mut t=trace("Browser automation","D:/Tools/thing.cmd");
        t.source="path".into();
        t.manifest="Browser automation CLI for AI agents".into();
        let host=trace("找 AI 对话","C:/Windows/wscript.exe");
        for c in classify(&[t,host],&[],&RuleSet::default(),&BTreeMap::new()) {
            assert_eq!(c.status,"pending"); assert!(!c.suggested);
        }
    }

    #[test]
    fn evidence_requires_role_and_independent_installation_and_respects_exclusions() {
        let mut t=trace("Meteor AI Agent","D:/Apps/Meteor.exe");
        t.source="registry".into();
        t.publisher="Acme".into();
        let assess=|items:&[ProgramTrace]|classify(items,&[],&RuleSet::default(),&BTreeMap::new());
        assert_eq!(assess(&[t.clone()])[0].status,"pending");
        let mut shortcut=t.clone();shortcut.source="shortcut".into();
        assert!(assess(&[t.clone(),shortcut])[0].inferred);
        let old=assess(&[t.clone()])[0].id.clone();
        t.description="AI assistant".into();
        let saved=BTreeMap::from([(old,"exclude".to_string())]);
        assert_eq!(classify(&[t.clone()],&[],&RuleSet::default(),&saved)[0].status,"excluded");
        let exclude=rules(r#"{"id":"no","category":"exclude","match_exes":["Meteor.exe"],"reason":"local"}"#);
        assert_eq!(classify(&[t.clone()],&[],&exclude,&BTreeMap::new())[0].status,"excluded");
        for exe in ["setup.exe","Updater.exe","wscript.exe","firefox.exe","Code.exe","Launcher.exe",
            "NebulaHelper.exe","proxy.exe","node.exe","start.bat","Service.exe"] {
            let item=ProgramTrace{path:format!("C:/Product/{exe}"),..t.clone()};
            assert_ne!(assess(&[item])[0].status,"recognized","{exe}");
        }
        t.entry_key="args".into();
        assert_eq!(assess(&[t.clone()])[0].status,"pending");
        t.entry_key.clear();
        t.source="process".into();
        assert_eq!(assess(&[t])[0].status,"pending");
    }

    #[test]
    fn unknown_is_pending() {
        assert_eq!(classify(&[trace("Mystery", "C:/Apps/mystery.exe")], &[], &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
    }
    #[test]
    fn suggestions_skip_script_hosts_and_ssh_but_keep_other_programs_searchable() {
        let found = classify(&[
            trace("启动 AI 工具", "C:/Windows/wscript.exe"),
            trace("start-ssh-agent", "C:/Tools/start-ssh-agent.cmd"),
            trace("Ollama", "C:/Tools/ollama.exe"),
            trace("copilot", "D:/VS Code/bin/copilot-shim/copilot.exe"),
            ProgramTrace { source:"process".into(), ..trace("WorkBuddy AI", "C:/Tools/WorkBuddyAI-app.exe") },
        ], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|c| c.status == "pending"));
        assert_eq!(found.iter().filter(|c| c.suggested).map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Ollama"]);
    }

    #[test]
    fn ai_semantics_are_pending_only() {
        let c = classify(&[trace("大模型助手", "C:/Apps/a.exe")], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c[0].status, "pending");
        assert!(c[0].suggested);
    }
    #[test]
    fn known_name_and_unique_exe_recognize() {
        let known = vec![KnownProduct {
            id: "k".into(),
            name: "Known App".into(),
            exe_names: vec!["known.exe".into()],
        }];
        let a = classify(&[trace("KnownApp", "C:/Apps/a.exe")], &known, &RuleSet::default(), &BTreeMap::new());
        let b = classify(&[trace("Other", "C:/Apps/known.exe")], &known, &RuleSet::default(), &BTreeMap::new());
        assert_eq!(a[0].known_id, None, "同名但主程序不符不能修复路径");
        assert_eq!(b[0].known_id.as_deref(), Some("k"));
    }
    #[test]
    fn ambiguous_exe_is_not_recognized() {
        let known = vec![
            KnownProduct {
                id: "a".into(),
                name: "A".into(),
                exe_names: vec!["shared.exe".into()],
            },
            KnownProduct {
                id: "b".into(),
                name: "B".into(),
                exe_names: vec!["shared.exe".into()],
            },
        ];
        assert_eq!(classify(&[trace("Other", "C:/Apps/shared.exe")], &known, &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
        let generic = vec![KnownProduct {
            id: "g".into(),
            name: "Generic".into(),
            exe_names: vec!["launcher.exe".into()],
        }];
        assert_eq!(classify(&[trace("Other", "C:/Apps/launcher.exe")], &generic, &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
    }
    #[test]
    fn shared_hyperconnect_only_matches_xiaoai_name_and_exe() {
        let c = classify(
            &[trace("超级小爱", r"C:\MI\HyperConnect\hyperConnect.exe"), trace("小米互联", r"C:\MI\HyperConnect\hyperConnect.exe")],
            &[],
            &bundled_rules(),
            &BTreeMap::new(),
        );
        assert_eq!(c.iter().find(|x| x.name == "超级小爱").unwrap().status, "recognized");
        assert_eq!(c.iter().find(|x| x.name == "小米互联").unwrap().status, "pending");
    }
    #[test]
    fn different_shortcut_keys_get_different_ids() {
        let mut a = trace("Shared", "C:/Apps/shared.exe");
        a.entry_key = "one".into();
        let mut b = a.clone();
        b.entry_key = "two".into();
        let c = classify(&[a, b], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c.len(), 2);
        assert_ne!(c[0].id, c[1].id);
    }
    #[test]
    fn same_name_in_different_locations_stays_separate() {
        let c = classify(&[trace("Same", "C:/One/app.exe"), trace("Same", "D:/Two/app.exe")], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c.len(), 2);
        assert_ne!(c[0].id, c[1].id);
    }
    #[test]
    fn no_key_source_evidence_merges_for_one_entry() {
        let mut a = trace("Same", "C:/Apps/app.exe");
        a.source = "registry".into();
        let mut b = a.clone();
        b.source = "shortcut".into();
        let c = classify(&[a, b], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].sources.len(), 2);
    }
    #[test]
    fn unkeyed_parameterized_launches_split_and_do_not_store_arguments() {
        let mut a = trace("Shared", "C:/Apps/shared.exe");
        a.launch = r#""C:/Apps/shared.exe" --profile one"#.into();
        let mut b = a.clone();
        b.launch = r#""C:/Apps/shared.exe" --profile two"#.into();
        let c = classify(&[a, b], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c.len(), 2);
        assert_ne!(c[0].id, c[1].id);
        assert!(c.iter().all(|x| !x.entry_key.contains("profile") && !x.launch.contains("profile")));
    }
    #[test]
    fn numeric_version_directories_keep_ids_stable() {
        let a = classify(&[trace("App", "C:/Apps/App/2.0.4.1/app.exe")], &[], &RuleSet::default(), &BTreeMap::new());
        let b = classify(&[trace("App", r"c:\apps\app\2.1.0.0\app.exe")], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(a[0].id, b[0].id);
    }
    fn coze() -> Vec<KnownProduct> {
        vec![KnownProduct {
            id: "coze".into(),
            name: "扣子".into(),
            exe_names: vec!["Coze.exe".into()],
        }]
    }
    /// 2026-12-12 用户报的重复卡：注册表 DisplayName 是 "Coze 1.1.53"（自带版本号），
    /// 开始菜单快捷方式是「扣子」，两者指向同一个 Coze.exe。按名字分组必然拆两张，
    /// 而且下次升到 1.1.54 又会多一张。现在按产品身份归并成一张，显示中文品牌名。
    #[test]
    fn registry_versioned_name_and_chinese_shortcut_merge_into_one_card() {
        let exe = r"D:\Apps\Coze\Coze.exe";
        let mut reg = trace("Coze 1.1.53", exe);
        reg.source = "registry".into();
        reg.publisher = "ByteDance".into();
        let mut lnk = trace("扣子", exe);
        lnk.source = "shortcut".into();
        // classify_store 分类前会清空 launch（原始命令行不参与身份判定），测试照此写。
        let c = classify(&[reg, lnk], &coze(), &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c.len(), 1, "同一 exe 的两个名字该并成一张卡：{:?}", c.iter().map(|x| &x.name).collect::<Vec<_>>());
        assert_eq!(c[0].name, "扣子", "显示名该用中文品牌名，不是注册表的带版本号名字");
        assert_eq!(c[0].sources, vec!["registry".to_string(), "shortcut".to_string()]);
        assert_eq!(c[0].known_id.as_deref(), Some("coze"));
    }
    /// 升级到 1.1.54 之后卡片 id 不能变，否则用户对这张卡的隐藏/排序/账号全部丢失。
    #[test]
    fn version_bump_keeps_card_identity_and_drops_version_from_title() {
        let exe = r"D:\Apps\Coze\Coze.exe";
        let before = classify(&[trace("Coze 1.1.53", exe)], &coze(), &RuleSet::default(), &BTreeMap::new());
        let after = classify(&[trace("Coze 1.1.54", exe)], &coze(), &RuleSet::default(), &BTreeMap::new());
        assert_eq!(before[0].id, after[0].id);
        assert_eq!(after[0].name, "扣子");
    }
    /// 剥版本号只认末尾的纯数字点分词，别把产品名里的数字切掉。
    #[test]
    fn strip_version_only_takes_trailing_numeric_token() {
        assert_eq!(strip_version("Coze 1.1.53"), "Coze");
        assert_eq!(strip_version("ZCode 4.2.0"), "ZCode");
        assert_eq!(strip_version("7-Zip 26.06 (x64)"), "7-Zip 26.06 (x64)");
        assert_eq!(strip_version("扣子"), "扣子");
        assert_eq!(strip_version("Python 3.14 (64-bit)"), "Python 3.14 (64-bit)");
    }
    /// 共用宿主那条规则不能被这次改动带崩：同一个 exe 的两个不同入口（不同参数）
    /// 仍要各算一张卡。区别只在于第一维按产品身份归并，不再按名字拆。
    #[test]
    fn same_product_different_entry_keys_still_split() {
        let exe = r"C:\Apps\Coze\Coze.exe";
        let mut a = trace("扣子", exe);
        a.entry_key = "one".into();
        let mut b = trace("Coze 1.1.53", exe);
        b.entry_key = "two".into();
        let c = classify(&[a, b], &coze(), &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c.len(), 2, "不同入口键是两份入口，不能互吞");
        assert!(c.iter().all(|x| x.name == "扣子"));
    }
    /// VS Code 本身不足以证明安装了 Copilot。
    #[test]
    fn shared_exe_without_name_evidence_keeps_its_own_card() {
        let known = vec![KnownProduct {
            id: "github-copilot".into(),
            name: "GitHub Copilot".into(),
            exe_names: vec!["Code.exe".into()],
        }];
        let exe = r"D:\VSCode\Microsoft VS Code\Code.exe";
        let mut shortcut = trace("Visual Studio Code", exe);
        shortcut.source = "shortcut".into();
        let c = classify(&[trace("Microsoft Visual Studio Code (User)", exe), shortcut], &known, &RuleSet::default(), &BTreeMap::new());
        assert!(c.iter().all(|x| x.known_id.is_none() && x.status == "pending"));
        let names: Vec<&str> = c.iter().map(|x| x.name.as_str()).collect();
        assert!(names.iter().all(|n| *n != "GitHub Copilot"), "VS Code 不能被顶成 Copilot：{names:?}");
        assert_eq!(c.len(), 2, "两个叫法仍按名字各成一张卡（没有产品归并）：{names:?}");
    }
    /// "卸载豆包" 也指向 Doubao.exe。安全排除不能参与产品归并，否则整个豆包卡
    /// 会被 rank 更高的 safety 拖成 excluded（用户就再也看不到豆包了）。
    #[test]
    fn uninstaller_entry_is_not_swallowed_by_product_merge() {
        let known = vec![KnownProduct {
            id: "doubao".into(),
            name: "豆包".into(),
            exe_names: vec!["Doubao.exe".into()],
        }];
        let exe = r"D:\Apps\Doubao\Doubao.exe";
        let mut uninstall = trace("卸载豆包", exe);
        uninstall.entry_key = "abc".into();
        let c = classify(&[trace("豆包", exe), uninstall], &known, &RuleSet::default(), &BTreeMap::new());
        let app = c.iter().find(|x| x.name == "豆包").expect("豆包卡该在");
        assert_eq!(app.status, "recognized");
        assert_eq!(c.iter().filter(|x| x.name == "豆包").count(), 1, "卸载器不能并进产品卡");
    }
    #[test]
    fn custom_rules_add_matches_and_require_all_supplied_identity_groups() {
        let r = rules(r#"{"id":"custom","match_names":["My App"],"match_exes":["app.exe"],"category":"ai","reason":"local"}"#);
        assert_eq!(classify(&[trace("MyApp", "C:/app.exe")], &[], &r, &BTreeMap::new())[0].status, "recognized");
        assert_eq!(classify(&[trace("MyApp", "C:/other.exe")], &[], &r, &BTreeMap::new())[0].status, "pending");
    }
    #[test]
    fn invalid_rules_are_rejected() {
        for s in [
            r#"{"version":2,"rules":[]}"#,
            r#"{"version":1,"rules":[{"id":"x","category":"ai","reason":"x"}]}"#,
            r#"{"version":1,"rules":[{"id":"x","match_names":["x"],"category":"other","reason":"x"}]}"#,
            r#"{"version":1,"rules":[{"id":"x","match_names":["x"],"category":"ai","reason":"x"},{"id":"X","match_exes":["x.exe"],"category":"ai","reason":"y"}]}"#,
            r#"{"version":1,"rules":[{"id":"x","match_exes":["C:/x.exe"],"category":"ai","reason":"x"}]}"#,
        ] {
            assert!(parse_rules(s).is_err());
        }
        assert!(parse_rules(&format!("{{\"version\":1,\"rules\":[]}}{}", " ".repeat(256 * 1024))).is_err());
        let many = (0..513).map(|i| format!(r#"{{"id":"r{i}","match_names":["n{i}"],"category":"ai","reason":"x"}}"#)).collect::<Vec<_>>().join(",");
        assert!(parse_rules(&format!("{{\"version\":1,\"rules\":[{many}]}}")).is_err());
    }
    #[test]
    fn manual_decisions_override_rules_but_not_safety_exclusion() {
        let t = trace("Unknown", "C:/unknown.exe");
        let id = classify(std::slice::from_ref(&t), &[], &RuleSet::default(), &BTreeMap::new())[0].id.clone();
        let d = BTreeMap::from([(id.clone(), "include".into())]);
        assert_eq!(classify(&[t.clone()], &[], &RuleSet::default(), &d)[0].status, "recognized");
        let d = BTreeMap::from([(id, "exclude".into())]);
        assert_eq!(classify(&[t], &[], &RuleSet::default(), &d)[0].status, "excluded");
        let t = trace("Uninstall Unknown", "C:/uninstall.exe");
        let id = classify(std::slice::from_ref(&t), &[], &RuleSet::default(), &BTreeMap::new())[0].id.clone();
        let d = BTreeMap::from([(id, "include".into())]);
        assert_eq!(classify(&[t], &[], &RuleSet::default(), &d)[0].status, "excluded");
    }
    #[test]
    fn path_substrings_do_not_claim_a_product() {
        let k = vec![KnownProduct {
            id: "ai".into(),
            name: "AI Product".into(),
            exe_names: vec!["ai.exe".into()],
        }];
        assert_eq!(classify(&[trace("Notepad", "C:/AI Product/notepad.exe")], &k, &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
    }
    #[test]
    fn helper_exclusion_uses_name_or_exe_not_parent_path_and_keeps_updateai() {
        assert_eq!(classify(&[trace("AI Assistant", "C:/Apps/uninstaller.exe")], &[], &RuleSet::default(), &BTreeMap::new())[0].status, "excluded");
        assert!(maintenance_entry("妙手", "D:/Apps/unins000.exe"));
        assert!(maintenance_entry("卸载 妙手", "D:/Apps/妙手.exe"));
        assert!(!maintenance_entry("妙手", "D:/Install/妙手.exe"));
        assert_eq!(classify(&[trace("UpdateAI", "C:/Cloud/Update/UpdateAI.exe")], &[], &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
    }
}
