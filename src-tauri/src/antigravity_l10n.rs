//! Antigravity 界面汉化：接入 Obsidian Prism 插件的运行时宿主汉化（不再修改 app.asar）。
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

const PLUGIN_ID: &str = "obsidian-prism";

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn read_json_object(path: &Path) -> Result<Map<String, Value>, String> {
    if !path.is_file() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("{} 格式无效：{e}", path.display()))?;
    val.as_object()
        .cloned()
        .ok_or_else(|| format!("{} 根节点必须是 JSON 对象", path.display()))
}

fn write_json_atomic(path: &Path, obj: &Map<String, Value>) -> Result<(), String> {
    let parent = path.parent().ok_or("配置文件缺少父目录")?;
    fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    let mut text =
        serde_json::to_string_pretty(&Value::Object(obj.clone())).map_err(|e| e.to_string())?;
    text.push('\n');
    let tmp = parent.join(format!(".agy-cockpit-{}.tmp", std::process::id()));
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("写入临时配置失败：{e}"))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存配置失败：{e}"));
    }
    Ok(())
}

fn read_plugin_version(plugin_dir: &Path) -> Option<String> {
    for name in ["plugin.json", "install-manifest.json"] {
        let p = plugin_dir.join(name);
        if let Ok(obj) = read_json_object(&p) {
            if let Some(ver) = obj.get("version").and_then(|v| v.as_str()) {
                if !ver.trim().is_empty() {
                    return Some(ver.trim().to_string());
                }
            }
        }
    }
    None
}

fn is_chinese_locale(lang: &str) -> bool {
    matches!(lang, "auto" | "zh-CN" | "zh-TW")
}

fn status_at(home: &Path) -> Result<Value, String> {
    let gemini_config = home.join(".gemini").join("config");
    let global_cfg_path = gemini_config.join("config.json");
    let plugin_dir = gemini_config.join("plugins").join(PLUGIN_ID);
    let plugin_cfg_path = plugin_dir.join("config.json");

    let installed = plugin_dir.join("plugin.json").is_file();
    let version = if installed {
        read_plugin_version(&plugin_dir)
    } else {
        None
    };

    let global_cfg = read_json_object(&global_cfg_path)?;
    let enabled = global_cfg
        .get("plugins")
        .and_then(|v| v.as_object())
        .and_then(|p| p.get(PLUGIN_ID))
        .and_then(|v| v.as_object())
        .and_then(|entry| entry.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let plugin_cfg = if installed {
        read_json_object(&plugin_cfg_path)?
    } else {
        Map::new()
    };
    let host_localization = plugin_cfg
        .get("hostLocalization")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .to_string();
    let language = plugin_cfg
        .get("language")
        .and_then(|v| v.as_str())
        .or_else(|| plugin_cfg.get("lang").and_then(|v| v.as_str()))
        .unwrap_or("auto")
        .to_string();

    let localized =
        installed && enabled && host_localization != "off" && is_chinese_locale(&language);

    Ok(json!({
        "ok": true,
        "provider": PLUGIN_ID,
        "installed": installed,
        "enabled": enabled,
        "version": version,
        "host_localization": host_localization,
        "language": language,
        "localized": localized,
        "plugin_dir": plugin_dir.to_string_lossy(),
    }))
}

fn set_enabled_at(home: &Path, enable: bool, language: Option<&str>) -> Result<Value, String> {
    let gemini_config = home.join(".gemini").join("config");
    let global_cfg_path = gemini_config.join("config.json");
    let plugin_dir = gemini_config.join("plugins").join(PLUGIN_ID);
    let plugin_cfg_path = plugin_dir.join("config.json");

    if !plugin_dir.join("plugin.json").is_file() {
        return Err("未检测到 Obsidian Prism 插件，请先安装后再配置宿主汉化。".into());
    }

    if enable {
        let mut global_cfg = read_json_object(&global_cfg_path)?;
        let plugins = global_cfg
            .entry("plugins")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or("config.json 中的 plugins 字段格式无效")?;
        let entry = plugins
            .entry(PLUGIN_ID)
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or("config.json 中的 obsidian-prism 配置格式无效")?;
        entry.insert("enabled".into(), Value::Bool(true));
        write_json_atomic(&global_cfg_path, &global_cfg)?;
    }

    let mut plugin_cfg = read_json_object(&plugin_cfg_path)?;
    if enable {
        let target_lang = match language.map(str::trim).filter(|s| !s.is_empty()) {
            Some(l @ ("auto" | "zh-CN" | "zh-TW")) => l,
            Some(_) => return Err("不支持的语言选项".into()),
            None => "zh-CN",
        };
        plugin_cfg.insert("hostLocalization".into(), Value::String("on".into()));
        plugin_cfg.insert("language".into(), Value::String(target_lang.into()));
        plugin_cfg.insert("lang".into(), Value::String(target_lang.into()));
    } else {
        plugin_cfg.insert("hostLocalization".into(), Value::String("off".into()));
    }
    write_json_atomic(&plugin_cfg_path, &plugin_cfg)?;

    let mut state = status_at(home)?;
    if let Some(obj) = state.as_object_mut() {
        obj.insert(
            "msg".into(),
            Value::String(if enable {
                "已开启 Obsidian Prism 宿主汉化（如未立即生效可重启 Antigravity）".into()
            } else {
                "已关闭 Obsidian Prism 宿主汉化".into()
            }),
        );
    }
    Ok(state)
}

fn run(action: &str, language: Option<&str>) -> Result<Value, String> {
    let home = user_home().ok_or("无法定位当前用户目录")?;
    match action {
        "status" => status_at(&home),
        "enable" | "install" => set_enabled_at(&home, true, language),
        "disable" => set_enabled_at(&home, false, None),
        _ => Err("未知汉化操作".into()),
    }
}

#[tauri::command]
pub async fn antigravity_l10n(payload: Value) -> Result<Value, String> {
    let action = payload["action"].as_str().unwrap_or("status").to_owned();
    let language = payload["language"].as_str().map(ToOwned::to_owned);
    let result = tauri::async_runtime::spawn_blocking(move || run(&action, language.as_deref()))
        .await
        .map_err(|e| e.to_string())?;
    Ok(result.unwrap_or_else(|msg| json!({"ok": false, "msg": msg})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_home(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("cockpit-prism-l10n-{tag}-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn status_reports_missing_when_prism_not_installed() {
        let home = temp_home("missing");
        let s = status_at(&home).unwrap();
        assert_eq!(s["ok"], true);
        assert_eq!(s["installed"], false);
        assert_eq!(s["localized"], false);
        assert!(set_enabled_at(&home, true, None).is_err());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn enable_and_disable_updates_prism_and_global_config() {
        let home = temp_home("toggle");
        let plugin_dir = home.join(".gemini").join("config").join("plugins").join(PLUGIN_ID);
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(plugin_dir.join("plugin.json"), r#"{"name":"obsidian-prism","version":"1.0.8"}"#).unwrap();

        let enabled = set_enabled_at(&home, true, Some("zh-CN")).unwrap();
        assert_eq!(enabled["installed"], true);
        assert_eq!(enabled["enabled"], true);
        assert_eq!(enabled["localized"], true);
        assert_eq!(enabled["host_localization"], "on");
        assert_eq!(enabled["language"], "zh-CN");
        assert_eq!(enabled["version"], "1.0.8");

        let disabled = set_enabled_at(&home, false, None).unwrap();
        assert_eq!(disabled["host_localization"], "off");
        assert_eq!(disabled["localized"], false);
        let _ = fs::remove_dir_all(&home);
    }
}
