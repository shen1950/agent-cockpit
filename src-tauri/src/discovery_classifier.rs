use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

fn default_version() -> u32 {
    1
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
}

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
fn generic_exe(value: &str) -> bool {
    matches!(
        lower(leaf(value)).as_str(),
        "launcher.exe" | "update.exe" | "updater.exe" | "uninstall.exe" | "uninstaller.exe" | "setup.exe" | "installer.exe" | "helper.exe" | "electron.exe" | "crashpad_handler.exe"
    )
}

fn helper_exclusion(trace: &ProgramTrace) -> bool {
    fn marked(value: &str) -> bool {
        let tokens: Vec<String> = value.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|s| !s.is_empty()).map(str::to_string).collect();
        let english = tokens.iter().any(|t| {
            matches!(
                t.as_str(),
                "uninstall" | "uninstaller" | "uninst" | "updater" | "update" | "installer" | "install" | "setup" | "repair" | "maintenance" | "crashreporter" | "crashpad"
            ) || t.starts_with("uninstall")
                || t.starts_with("uninst")
                || t.ends_with("updater")
                || t.ends_with("installer")
        });
        english || ["卸载", "更新程序", "更新服务", "更新器", "安装程序", "安装向导", "修复工具", "辅助程序"].iter().any(|word| value.contains(word))
    }
    marked(&trace.name) || exe_names(trace).iter().any(|exe| marked(leaf(exe)))
}

fn known_match(trace: &ProgramTrace, known: &[KnownProduct]) -> Option<(String, String)> {
    if let Some(product) = known.iter().find(|p| compact(&p.name) == compact(&trace.name)) {
        return Some((product.id.clone(), "精确匹配内置产品名称".into()));
    }
    if !trace.executable {
        return None;
    }
    let actual = exe_names(trace);
    let hits: BTreeSet<String> = known
        .iter()
        .filter(|p| {
            p.exe_names.iter().any(|expected| {
                let expected = lower(leaf(expected));
                !expected.is_empty() && !generic_exe(&expected) && actual.iter().any(|exe| exe == &expected)
            })
        })
        .map(|p| p.id.clone())
        .collect();
    (hits.len() == 1).then(|| (hits.into_iter().next().unwrap(), "唯一非通用 exe 匹配内置产品".into()))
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
    let text = format!("{} {} {} {}", trace.name, trace.description, trace.publisher, trace.package_id).to_lowercase();
    let compact_text = compact(&text);
    ["人工智能", "大模型", "语言模型", "智能体", "智能助手", "ai助手", "ai智能体", "large language model", "machine learning"]
        .iter()
        .any(|s| compact_text.contains(&compact(s)))
        || text.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| matches!(t, "ai" | "llm" | "agent" | "copilot"))
}

fn stable_path(path: &str) -> String {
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
    if helper_exclusion(trace) {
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
        ("pending", None, "检测到 AI 相关语义，待确认".into())
    } else {
        ("pending", None, "未知软件，保留为待确认候选".into())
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

pub fn classify(traces: &[ProgramTrace], known: &[KnownProduct], rules: &RuleSet, decisions: &BTreeMap<String, String>) -> Vec<Candidate> {
    let mut bases: BTreeMap<(String, String), Vec<&ProgramTrace>> = BTreeMap::new();
    for trace in traces {
        bases.entry((compact(&trace.name), path_key(trace))).or_default().push(trace);
    }
    let mut groups: BTreeMap<(String, String, String), Vec<(&ProgramTrace, String)>> = BTreeMap::new();
    for ((name, path), traces) in bases {
        let explicit: BTreeSet<String> = traces.iter().map(|t| t.entry_key.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        let signatures: BTreeSet<String> = traces.iter().filter(|t| t.entry_key.trim().is_empty()).map(|t| launch_signature(t).unwrap_or_default()).collect();
        for trace in traces {
            let (group, value) = effective_entry(trace, &explicit, &signatures);
            groups.entry((name.clone(), path.clone(), group)).or_default().push((trace, value));
        }
    }

    let mut result = Vec::with_capacity(groups.len());
    for ((name_key, path_key, entry_group), mut traces) in groups {
        traces.sort_by_key(|(t, _)| (t.name.to_lowercase(), t.path.to_lowercase(), t.launch.to_lowercase(), t.source.to_lowercase()));
        let first = traces[0].0;
        let entry_key = traces.iter().map(|(_, k)| k.clone()).find(|k| !k.is_empty()).unwrap_or_default();
        let id = format!("auto-inventory-{}", fnv1a64(&format!("{name_key}\0{path_key}\0{}", entry_group.to_lowercase())));
        let (mut best, mut known_id, mut reasons, mut sources, mut executable) = ("pending", None, BTreeSet::new(), BTreeSet::new(), false);
        for (trace, _) in &traces {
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
        let safe = best == "safety";
        let mut status = match best {
            "safety" | "rule-exclude" => "excluded",
            "known" | "rule-ai" => "recognized",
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
            .map(|(t, _)| if t.path.trim().is_empty() { target(&t.launch).to_string() } else { t.path.clone() })
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default();
        let launch = traces
            .iter()
            .map(|(t, _)| {
                if !t.path.is_empty() && t.launch.to_lowercase().starts_with(&t.path.to_lowercase()) {
                    t.path.clone()
                } else {
                    target(&t.launch).to_string()
                }
            })
            .find(|s| !s.trim().is_empty())
            .unwrap_or_else(|| path.clone());
        let description = traces.iter().map(|(t, _)| t.description.clone()).find(|s| !s.trim().is_empty()).unwrap_or_default();
        let publisher = traces.iter().map(|(t, _)| t.publisher.clone()).find(|s| !s.trim().is_empty()).unwrap_or_default();
        let package_id = traces.iter().map(|(t, _)| t.package_id.clone()).find(|s| !s.trim().is_empty()).unwrap_or_default();
        result.push(Candidate {
            id,
            name: first.name.clone(),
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
    fn unknown_is_pending() {
        assert_eq!(classify(&[trace("Mystery", "C:/Apps/mystery.exe")], &[], &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
    }
    #[test]
    fn ai_semantics_are_pending_only() {
        let c = classify(&[trace("大模型助手", "C:/Apps/a.exe")], &[], &RuleSet::default(), &BTreeMap::new());
        assert_eq!(c[0].status, "pending");
        assert!(c[0].reasons[0].contains("AI 相关语义"));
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
        assert_eq!(a[0].known_id.as_deref(), Some("k"));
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
        assert_eq!(classify(&[trace("UpdateAI", "C:/Cloud/Update/UpdateAI.exe")], &[], &RuleSet::default(), &BTreeMap::new())[0].status, "pending");
    }
}
