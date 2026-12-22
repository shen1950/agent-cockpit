//! 任务卡片：直接启动原来那张独立桌面卡片，外观与交互一行不改。
//!
//! 卡片本体是 tkinter 写的 `widget.py`（配套 `app.py` 做数据抽取），原封不动编进 exe，
//! 首次使用时释放到数据根的 `task-card-runtime/`，再用系统 Python 起进程。
//! 之前试过用 WebView 重画一遍，字号、圆角、贴边行为怎么调都和原版对不上——所以这里
//! 不再重写界面，只负责「起进程 / 关进程」，界面完全交给原版脚本。
//!
//! 内置的用量采集运行时是精简版 Python，没有 tkinter，所以这张卡片用系统 Python
//! （和双击 `启动任务便签.cmd` 用的是同一个解释器）。
use serde_json::Value;
use std::{
    fs,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tauri::{AppHandle, WebviewWindow};

const WIDGET: &str = include_str!("../scripts/task-card/widget.py");
const APP: &str = include_str!("../scripts/task-card/app.py");
/// widget.py 用这个端口做单实例锁：端口已被占用就说明卡片已经在桌面上跑着。
const LOCK_PORT: u16 = 8794;
const CREATE_NO_WINDOW: u32 = 0x08000000;

static CHILD: Mutex<Option<Child>> = Mutex::new(None);
static PYTHON: OnceLock<Option<String>> = OnceLock::new();

fn runtime_dir() -> Result<PathBuf, String> {
    let dir = crate::registry::base_dir().join("task-card-runtime");
    if is_reparse(&dir) {
        return Err("任务卡片目录包含链接，已停止启动。".into());
    }
    fs::create_dir_all(&dir).map_err(|_| "无法创建任务卡片目录，请检查磁盘空间和权限。".to_string())?;
    write_script(&dir, "widget.py", WIDGET)?;
    write_script(&dir, "app.py", APP)?;
    Ok(dir)
}

fn is_reparse(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return fs::symlink_metadata(path)
            .map(|m| m.file_attributes() & 0x400 != 0)
            .unwrap_or(false);
    }
    #[cfg(not(windows))]
    {
        fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }
}

fn write_script(dir: &Path, name: &str, expected: &str) -> Result<(), String> {
    let path = dir.join(name);
    if is_reparse(&path) {
        return Err("任务卡片脚本包含链接，已停止启动。".into());
    }
    if fs::read_to_string(&path).ok().as_deref() == Some(expected) {
        return Ok(());
    }
    fs::write(&path, expected).map_err(|_| "无法释放任务卡片脚本，请检查磁盘空间和权限。".to_string())
}

fn card_running() -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], LOCK_PORT)),
        Duration::from_millis(200),
    )
    .is_ok()
}

/// 系统 Python：优先 pythonw（无控制台窗口）。必须带 tkinter，否则原版卡片起不来。
fn python() -> Result<String, String> {
    if let Some(found) = PYTHON.get() {
        return found
            .clone()
            .ok_or_else(|| "本机没有带 tkinter 的 Python，无法显示任务卡片。".to_string());
    }
    let mut picked = None;
    for name in ["pythonw.exe", "python.exe"] {
        let mut cmd = Command::new(name);
        cmd.args(["-c", "import tkinter"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if cmd.status().map(|s| s.success()).unwrap_or(false) {
            picked = Some(name.to_string());
            break;
        }
    }
    let _ = PYTHON.set(picked.clone());
    picked.ok_or_else(|| "本机没有带 tkinter 的 Python，无法显示任务卡片。".to_string())
}

pub fn show(_app: &AppHandle) -> Result<(), String> {
    // 已经有一张在跑（可能是双击启动脚本起的那张）就不再重复启动，原版会弹"已在运行"。
    if card_running() {
        return Ok(());
    }
    let dir = runtime_dir()?;
    let mut cmd = Command::new(python()?);
    cmd.arg(dir.join("widget.py"))
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("无法启动任务卡片：{e}"))?;
    *CHILD.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    Ok(())
}

pub fn close(_app: &AppHandle) -> Result<(), String> {
    if let Some(mut child) = CHILD.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(());
    }
    if !card_running() {
        return Ok(());
    }
    // 卡片是别的入口起的（双击启动脚本）：按命令行认领，只结束 widget.py 那几个进程。
    let ps = "Get-CimInstance Win32_Process | Where-Object { $_.Name -match '^python' \
              -and $_.CommandLine -like '*widget.py*' } | ForEach-Object { $_.ProcessId }";
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags_no_window()
        .output()
        .map_err(|e| format!("无法关闭任务卡片：{e}"))?;
    for pid in String::from_utf8_lossy(&out.stdout).lines() {
        let pid = pid.trim();
        if !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()) {
            let _ = Command::new("taskkill")
                .args(["/PID", pid, "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags_no_window()
                .status();
        }
    }
    Ok(())
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

#[tauri::command]
pub async fn task_card(
    app: AppHandle,
    window: WebviewWindow,
    op: String,
    _p: Value,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("仅限驾驶舱主窗口".into());
    }
    tauri::async_runtime::spawn_blocking(move || match op.as_str() {
        "show" => show(&app),
        "close" => close(&app),
        _ => Err("未知任务卡片操作".into()),
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_card_is_the_original_standalone_script() {
        // 卡片本体必须与独立版逐字节一致：界面一旦重写就会和原版对不上（2026-12-22 实测）。
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (name, embedded) in [("widget.py", WIDGET), ("app.py", APP)] {
            let standalone = root
                .join("../projects/01-agent-tooling/task-notes")
                .join(name);
            if let Ok(bytes) = fs::read(&standalone) {
                assert_eq!(
                    embedded.as_bytes(),
                    bytes.as_slice(),
                    "{name} 必须与独立版一致"
                );
            }
        }
        assert!(WIDGET.contains("import tkinter"));
        assert!(WIDGET.contains("正在进行的任务"));
        assert!(WIDGET.contains("LOCK_PORT = 8794"));
    }

    #[test]
    fn reparse_points_are_rejected() {
        assert!(!is_reparse(Path::new("Z:/definitely-missing-path")));
    }
}
