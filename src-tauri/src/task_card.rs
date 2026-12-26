//! 内置任务卡片。每个实例只持有自己的子进程，通过私有管道控制。
use serde_json::{json, Value};
use std::{
    fs, io::{BufRead, BufReader, Write}, path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio}, sync::{Mutex, OnceLock, LazyLock},
    time::{Duration, Instant}, os::windows::process::CommandExt,
};
use tauri::{AppHandle, Emitter, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

const WALL: &str = include_str!("../scripts/task-card/index.html");
const WIDGET: &str = include_str!("../scripts/task-card/widget.py");
const APP: &str = include_str!("../scripts/task-card/app.py");
static ITEM: OnceLock<tauri::menu::CheckMenuItem<tauri::Wry>> = OnceLock::new();
#[derive(Default)]
struct Card {
    input: Option<ChildStdin>,
    ready: bool,
    closing: bool,
    error: String,
}
static CARD: LazyLock<Mutex<Card>> = LazyLock::new(Default::default);

pub fn register(item: tauri::menu::CheckMenuItem<tauri::Wry>) {
    let _ = ITEM.set(item);
}

fn card() -> std::sync::MutexGuard<'static, Card> {
    CARD.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn snapshot() -> Value {
    let c = card();
    json!({"running":c.ready,"busy":c.closing || (c.input.is_some() && !c.ready),"error":c.error})
}

pub fn sync_menu() {
    let ready = card().ready;
    if let Some(item) = ITEM.get() { let _ = item.set_checked(ready); }
}

fn publish(app: &AppHandle) {
    sync_menu();
    let state = snapshot();
    let _ = app.emit_to("main", "task-card-state", state);
}

fn fail(app: &AppHandle, message: &str) {
    card().error = message.to_owned();
    crate::lifecycle::note(message);
    let _ = app.notification().builder().title("任务卡片").body(message).show();
    publish(app);
}

fn runtime_dir() -> Result<PathBuf, String> {
    let dir = crate::registry::base_dir().join("task-card-runtime");
    if is_reparse(&dir) {
        return Err("任务卡片目录包含链接，已停止启动。".into());
    }
    fs::create_dir_all(&dir).map_err(|_| "无法创建任务卡片目录，请检查磁盘空间和权限。".to_string())?;
    write_script(&dir, "widget.py", WIDGET)?;
    write_script(&dir, "app.py", APP)?;
    write_script(&dir, "index.html", WALL)?;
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


// pythonw 没有标准流。用 python 加 CREATE_NO_WINDOW 保留管道并隐藏控制台。
fn start(app: &AppHandle, c: &mut Card) -> Result<(), String> {
    let dir = runtime_dir()?;
    let mut child = Command::new("python.exe")
        .args(["-I", "-B", "-u", "-X", "utf8"])
        .arg(dir.join("widget.py")).arg("--managed")
        .current_dir(&dir)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn().map_err(|_| "无法启动任务卡片，请安装带 Tk 的 Python 并加入 PATH".to_string())?;
    let output = child.stdout.take().unwrap();
    c.input = child.stdin.take();
    c.error.clear();
    let app = app.clone();
    std::thread::spawn(move || {
        let mut error = "卡片启动失败，请检查 Python 的 tkinter 组件";
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if tx.send(line).is_err() { break; }
            }
        });
        let started = Instant::now();
        let mut closing = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) if line == "ready" => {
                    {
                        let mut c = card();
                        c.ready = true;
                        if let Err(e) = sync_hint(&mut c) {
                            c.error = e;
                        }
                    }
                    publish(&app);
                }
                Ok(line) if line == "occupied" => error = "卡片端口 8794 被占用，请先关闭旧卡片或检查冲突",
                Ok(line) => {
                    if let Some(port) = line.strip_prefix("wall ").and_then(|s| s.parse::<u16>().ok()) {
                        crate::show_main(&app);
                        let _ = app.emit_to("main", "task-card-wall", port);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(_) => {}
            }
            let c = card();
            if c.closing && closing.get_or_insert_with(Instant::now).elapsed().as_secs() >= 3 {
                let _ = child.kill();
                break;
            }
            if !c.ready && started.elapsed().as_secs() >= 12 {
                error = "任务卡片启动超时，请检查 Python 环境后重试";
                let _ = child.kill();
                break;
            }
        }
        let ok = child.wait().is_ok_and(|status| status.success());
        let old = std::mem::take(&mut *card());
        if !old.closing && (!ok || !old.ready) {
            fail(&app, if old.ready { "任务卡片意外退出，可在设置中重新打开" } else { error });
        } else {
            publish(&app);
        }
    });
    Ok(())
}

// 只传递已保存的显示偏好。启动时和设置变更后都在同一把锁内读取最新值。
fn card_style(cfg: &Value) -> Value {
    let style = &cfg["settings"]["task_card"]["text"];
    let family = match style["family"].as_str() {
        Some(v @ ("song" | "hei" | "kai" | "deng")) => v,
        _ => "yahei",
    };
    let spacing = match style["spacing"].as_str() {
        Some(v @ ("compact" | "loose")) => v,
        _ => "normal",
    };
    json!({"family":family, "size":style["size"].as_i64().unwrap_or(10).clamp(8,16), "spacing":spacing})
}

fn sync_hint(c: &mut Card) -> Result<(), String> {
    if let Some(input) = c.input.as_mut() {
        let cfg = crate::registry::load_config();
        let show = cfg["settings"]["task_card"]["edge_hint"].as_bool().unwrap_or(false);
        writeln!(input, "style {}", card_style(&cfg))
            .map_err(|_| "字体偏好已保存，请重新打开任务卡片".to_owned())?;
        writeln!(input, "{}", if show { "hint_on" } else { "hint_off" })
            .map_err(|_| "贴边偏好已保存，请重新打开任务卡片".to_owned())?;
    }
    Ok(())
}

fn apply(app: &AppHandle, op: &str) -> Result<(), String> {
    let mut c = card();
    if c.closing { return Ok(()); }
    match op {
        "show" | "toggle" if c.input.is_none() => start(app, &mut c),
        "show" => Ok(()),
        "sync_hint" | "sync_style" => sync_hint(&mut c),
        "close" | "toggle" => {
            if let Some(mut input) = c.input.take() {
                c.closing = true;
                let _ = writeln!(input, "close");
            }
            Ok(())
        }
        "reset" | "reset_size" | "wall" if c.ready => {
            writeln!(c.input.as_mut().unwrap(), "{}", op).map_err(|_| "卡片已关闭，请重新打开".to_owned())
        }
        _ => Err("请先打开任务卡片".to_owned()),
    }
}

pub fn request(app: &AppHandle, op: &str) -> Result<Value, String> {
    if let Err(e) = apply(app, op) {
        fail(app, &e);
        return Err(e);
    }
    publish(app);
    Ok(snapshot())
}

pub fn shutdown() {
    let mut c = card();
    if let Some(mut input) = c.input.take() {
        c.closing = true;
        let _ = writeln!(input, "close");
    }
}

#[tauri::command]
pub async fn task_card(app: AppHandle, window: WebviewWindow, op: String) -> Result<Value, String> {
    if window.label() != "main" { return Err("仅限驾驶舱主窗口".into()); }
    tauri::async_runtime::spawn_blocking(move || request(&app, &op))
        .await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn style_sends_only_supported_display_fields() {
        assert_eq!(card_style(&json!({})), json!({"family":"yahei","size":10,"spacing":"normal"}));
        let cfg = json!({"settings":{"task_card":{"text":{"family":"kai","size":50,"spacing":"loose","extra":123}}}});
        assert_eq!(card_style(&cfg), json!({"family":"kai","size":16,"spacing":"loose"}));
    }
    #[test]
    fn default_card_is_closed_and_assets_are_complete() {
        assert_eq!(snapshot(), json!({"running":false,"busy":false,"error":""}));
        assert!(WIDGET.contains("任务清单") && WIDGET.contains("待验收") && APP.contains("def live_payload"));
        assert!(WALL.contains("/api/tasks") && WALL.contains("/api/action"));
    }
}
