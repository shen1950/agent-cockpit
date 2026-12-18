//! 能力策略只接受登记后的应用和本机设置。证据、分数、产品描述和外部规则不能授权。
#[path = "adaptive_quota.rs"]
mod meter;
#[path = "adaptive_sources.rs"]
mod sources;
pub(crate) use sources::same_source_name;
#[path = "adaptive_profiles.rs"]
pub(crate) mod profiles;
use crate::registry::{self, AppDef};
use serde_json::Value;
use std::path::Path;

pub(crate) fn new_entry(id: String, name: String, path: String) -> AppDef {
    AppDef {
        id,
        name,
        kind: if Path::new(&path)
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat"))
        {
            "cli"
        } else {
            "plain"
        }
        .into(),
        exes: vec![path],
        env: String::new(),
        discovered: true,
        adaptive: true,
        isolatable: false,
        profile: None,
        first_seen: 0,
        seen: false,
    }
}

#[derive(Default, Debug, serde::Serialize)]
pub(crate) struct Capabilities {
    pub launch_only: bool,
    pub adaptive: Option<Value>,
    pub identity_only: bool,
    pub isolatable: bool,
    pub auth_switch: bool,
    pub swap_ok: bool,
    pub local_quota: bool,
    pub web_quota: bool,
}

impl Capabilities {
    pub(crate) fn attach(
        &mut self,
        app: &AppDef,
        exe: &Path,
        direct: bool,
        cfg: &Value,
        snap: &std::collections::HashMap<u32, crate::procs::ProcInfo>,
    ) {
        if !self.launch_only || !eligible(app) {
            return;
        }
        self.adaptive = profiles::overview(app, exe, direct, cfg, snap);
        if let Some(a) = &self.adaptive {
            // The legacy booleans authorize old credential and instance paths. Never set
            // them from a runtime fingerprint, profile evidence, or a quota snapshot.
            self.launch_only = !(a["quota"] == true
                || a["multi"] == true
                || a["windows"].as_array().is_some_and(|v| !v.is_empty())
                || a["profiles"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|p| p["initialized"] == true)));
        }
    }
}

pub(crate) fn eligible(app: &AppDef) -> bool {
    (app.id.starts_with("auto-inventory-") && app.discovered
        || app.id.starts_with("custom-") && app.adaptive)
        && !crate::machine::xiaoai::matches_app(app)
}
fn launch_only(app: &AppDef) -> bool {
    (app.discovered || eligible(app) || app.id == "officeplus-agent")
        && !crate::machine::xiaoai::matches_app(app)
}

pub(crate) fn allows_action(app: &AppDef, action: &str) -> bool {
    !launch_only(app)
        || matches!(
            action,
            "launch_app"
                | "mark_seen"
                | "forget_app"
                | "hide_app"
                | "unhide_app"
                | "app_move"
                | "open_dir"
                | "calc_size"
                | "delete"
                | "rename_instance"
                | "hide_account"
                | "unhide_account"
        )
}

pub(crate) fn resolve(cfg: &Value, app: &AppDef) -> Capabilities {
    if crate::machine::xiaoai::matches_app(app) {
        return Capabilities {
            identity_only: true,
            ..Default::default()
        };
    }
    if launch_only(app) {
        return Capabilities {
            launch_only: true,
            ..Default::default()
        };
    }
    Capabilities {
        isolatable: isolate_ok(cfg, app),
        auth_switch: registry::auth_switch_ok(&app.id),
        swap_ok: app.id != "codex-desktop"
            && app.kind != "plain"
            && registry::profile_dir(&app.id).is_some(),
        web_quota: crate::webquota::supports(&app.id),
        local_quota: crate::local_quota::store_for(&app.id).is_some(),
        ..Default::default()
    }
}

/// 该 Agent 能否真正多开：先看静态判定，再看实测结论（启动后校验失败会写进 app_caps）
pub(crate) fn isolate_ok(cfg: &Value, app: &crate::registry::AppDef) -> bool {
    if app.discovered || eligible(app) || crate::machine::xiaoai::matches_app(app) {
        return false;
    }
    if matches!(app.id.as_str(), "antigravity" | "antigravity-ide" | "zcode") {
        return false;
    }
    // CLI（CODEX_HOME 环境变量）与 Chromium PWA（--user-data-dir）都是目录隔离，
    // 实测都真能并存，不需要靠 app_caps 记录"试过没有"
    if app.kind == "cli" || app.kind == "pwa" {
        return true;
    }
    if app.kind == "plain" {
        return false;
    }
    match cfg
        .get("app_caps")
        .and_then(|c| c.get(&app.id))
        .and_then(|v| v.as_bool())
    {
        Some(b) => b,
        None => app.isolatable,
    }
}

#[test]
fn discovered_command_and_desktop_are_open_only_even_with_a_stale_capability_override() {
    for exe in ["unknown.cmd", "unknown.bat", "unknown.exe"] {
        let mut app = new_entry(
            "auto-inventory-novel".into(),
            "Example AI".into(),
            exe.into(),
        );
        let cfg = serde_json::json!({"app_caps":{"auto-inventory-novel":true}});
        assert!(app.profile.is_none() && !app.isolatable);
        app.isolatable = true;
        let caps = resolve(&cfg, &app);
        assert!(
            caps.launch_only
                && !caps.auth_switch
                && !caps.isolatable
                && !caps.swap_ok
                && !caps.local_quota
                && !caps.web_quota
                && !caps.identity_only
        );
        assert!(!isolate_ok(&cfg, &app));
        assert!(allows_action(&app, "launch_app"));
        for act in [
            "seed_sources",
            "new_instance",
            "rebind_instance",
            "auth_switch",
            "swap_set",
            "launch",
            "quota_pack_save",
        ] {
            assert!(!allows_action(&app, act));
        }
    }
    let cli = registry::apps()
        .into_iter()
        .find(|a| a.id == "codex")
        .unwrap();
    assert!(isolate_ok(&Value::Null, &cli));
}
