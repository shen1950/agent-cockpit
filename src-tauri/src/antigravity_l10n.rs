//! Antigravity 桌面端汉化。Node 引擎读取 ASAR 索引，安装时先校验新包再替换原件。
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const ENGINE_JS: &str = "localization_engine.js";
static INSTALL: Mutex<()> = Mutex::new(());

/// Antigravity 的 resources/app.asar，解析链与 antigravity.rs 的 detect_ide_version 同源。
fn asar_path() -> Option<PathBuf> {
    let app = crate::registry::app_def(crate::antigravity::APP)?;
    let exe = crate::registry::resolve_exe(&app)?;
    let asar = exe.parent()?.join("resources").join("app.asar");
    asar.is_file().then_some(asar)
}

/// 汉化引擎目录：从 exe 往上找 tools/antigravity-l10n，找不到再试当前工作目录。
/// 覆盖两种布局：开发态 bin/ 下运行（项目根有 tools/）和安装后的独立目录。
fn engine_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..4 {
            match dir.take() {
                Some(d) => {
                    candidates.push(d.join("tools").join("antigravity-l10n"));
                    dir = d.parent().map(Path::to_path_buf);
                }
                None => break,
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("tools").join("antigravity-l10n"));
    }
    candidates.into_iter().find(|d| {
        [ENGINE_JS, "archive.cjs", "dicts/common.json"]
            .iter()
            .all(|name| d.join(name).is_file())
    })
}

fn engine_command(engine: &Path, asar: &Path, install: bool) -> Result<String, String> {
    let mut cmd = Command::new("node");
    cmd.arg(engine.join(ENGINE_JS))
        .arg("--install-dir")
        .arg(asar);
    if install {
        cmd.args([
            "--brand-title",
            "english",
            "--no-restart",
            "--localization-only",
        ]);
    } else {
        cmd.arg("--status");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .current_dir(engine)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法运行 Node.js，请检查安装和 PATH：{e}"))?;
    fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    }
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let limit = Duration::from_secs(if install { 300 } else { 10 });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match other {
                    Err(e) => format!("无法读取汉化引擎状态：{e}"),
                    _ => format!("汉化引擎等待超时（{} 秒），请刷新状态", limit.as_secs()),
                });
            }
        }
    };
    let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    if status.success() {
        Ok(stdout)
    } else {
        let stderr = err.join().unwrap_or_default();
        Err(format!(
            "汉化引擎失败：{}",
            String::from_utf8_lossy(&stderr).trim()
        ))
    }
}

fn run(action: &str) -> Result<Value, String> {
    let install = match action {
        "install" => true,
        "status" => false,
        _ => return Err("未知汉化操作".into()),
    };
    let _guard = if install {
        Some(INSTALL.try_lock().map_err(|_| "汉化正在安装中")?)
    } else {
        None
    };
    let asar = asar_path();
    let engine = engine_dir();
    if let (Some(asar), Some(engine)) = (&asar, &engine) {
        let log = if install {
            engine_command(engine, asar, true)?
        } else {
            String::new()
        };
        let stdout = engine_command(engine, asar, false)?;
        let result: Value =
            serde_json::from_str(&stdout).map_err(|e| format!("汉化状态无法解析：{e}"))?;
        let version = result["version"].as_str().ok_or("缺少客户端版本")?;
        let localized = result["localized"].as_bool().ok_or("缺少汉化状态")?;
        if install && !localized {
            return Err("当前程序包未通过汉化校验".into());
        }
        Ok(
            json!({"ok":true, "found":true, "version":version, "localized":localized,
            "engine_ready":true, "node_ready":true, "output":log.trim_end(),
            "msg":if install { "汉化已安装，重新打开 Antigravity 生效" } else { "" }}),
        )
    } else if install {
        Err("未找到 Antigravity 程序包或汉化引擎，请刷新状态".into())
    } else {
        Ok(
            json!({"ok":true, "found":asar.is_some(), "engine_ready":engine.is_some(),
            "node_ready":false}),
        )
    }
}

#[tauri::command]
pub async fn antigravity_l10n(payload: Value) -> Result<Value, String> {
    let action = payload["action"].as_str().unwrap_or("status").to_owned();
    let result = tauri::async_runtime::spawn_blocking(move || run(&action))
        .await
        .map_err(|e| e.to_string())?;
    Ok(result.unwrap_or_else(|msg| json!({"ok": false, "msg": msg})))
}
