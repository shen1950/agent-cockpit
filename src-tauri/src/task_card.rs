//! 独立的任务卡片窗口（「任务卡片」）。
//!
//! 和桌面助手分开：单独的置顶无边框窗口，只显示「此刻正在进行」的 Agent 任务，
//! 每个活跃对话一行。拖到屏幕边缘自动吸附并隐藏成贴边小标签，鼠标移开收回；
//! 点行或 ↗ 直接跳到对应 Agent（复用 AgentFind 的 /api/open），也可标记完成 / 忽略。
use serde_json::{json, Value};
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

const LABEL: &str = "task-card";
const DEFAULT_W: f64 = 396.0;
const DEFAULT_H: f64 = 460.0;
const SNAP_DIST: f64 = 24.0;

pub fn show(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(LABEL) {
        w.show().map_err(|e| e.to_string())?;
        let _ = w.emit("task-card-expand", ());
        return Ok(());
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("tasks.html".into()))
        .title("任务卡片")
        .inner_size(DEFAULT_W, DEFAULT_H)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .resizable(false)
        .build()
        .map_err(|e| e.to_string())?;
    if let Err(error) = window.set_zoom(1.0) {
        let _ = window.destroy();
        return Err(error.to_string());
    }
    // 首次位置：主屏工作区右上角（避开任务栏）；页面加载后会按保存的位置再 layout 一次。
    if let Ok(Some(m)) = window.primary_monitor() {
        let r = m.work_area();
        let scale = m.scale_factor();
        let w = (DEFAULT_W * scale).round() as i32;
        let x = r.position.x + r.size.width as i32 - w - (24.0 * scale).round() as i32;
        let y = r.position.y + (56.0 * scale).round() as i32;
        let _ = window.set_position(PhysicalPosition::new(x, y));
    }
    // 真正显示交给页面的第一次 layout：它会按保存的宽度/位置摆好再 show，避免闪一下。
    Ok(())
}

pub fn close(app: &AppHandle) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window(LABEL) {
        existing.destroy().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn layout(window: &WebviewWindow, p: &Value) -> Result<Value, String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let px = |v: f64| (v * scale).round() as i32;
    // 贴边小标签只有 26 逻辑宽，下限不能按整卡尺寸卡。
    let lw = p["w"].as_f64().unwrap_or(DEFAULT_W).clamp(20.0, 1400.0);
    let lh = p["h"].as_f64().unwrap_or(DEFAULT_H).clamp(20.0, 1400.0);
    let w = px(lw);
    let h = px(lh);
    let cur_pos = window.outer_position().map_err(|e| e.to_string())?;
    let cur_size = window.outer_size().map_err(|e| e.to_string())?;
    let (cx, cy) = match (p["x"].as_i64(), p["y"].as_i64()) {
        (Some(x), Some(y)) => (x as i32, y as i32),
        _ => (cur_pos.x, cur_pos.y),
    };
    let monitors = window.available_monitors().map_err(|e| e.to_string())?;
    let monitor = monitors
        .into_iter()
        .find(|m| {
            let r = m.work_area();
            cx >= r.position.x
                && cy >= r.position.y
                && cx < r.position.x + r.size.width as i32
                && cy < r.position.y + r.size.height as i32
        })
        .or(window.primary_monitor().map_err(|e| e.to_string())?)
        .ok_or("未检测到显示器")?;
    let r = monitor.work_area();
    let (left, top) = (r.position.x, r.position.y);
    let (right, bottom) = (left + r.size.width as i32, top + r.size.height as i32);
    if right <= left || bottom <= top {
        return Err("显示器可用区域无效".into());
    }
    let mut edge = p["edge"].as_str().unwrap_or("").to_string();
    if edge.is_empty() && p["detect"].as_bool() == Some(true) && p["mode"].as_str() == Some("panel") {
        // 拖完松手时按窗口实际位置判断离哪条边最近，够近就吸附。
        let cw = cur_size.width as i32;
        let ch = cur_size.height as i32;
        let mut edges = [
            ("left", (cur_pos.x - left).abs()),
            ("right", (right - (cur_pos.x + cw)).abs()),
            ("top", (cur_pos.y - top).abs()),
            ("bottom", (bottom - (cur_pos.y + ch)).abs()),
        ];
        edges.sort_by_key(|e| e.1);
        if edges[0].1 <= px(SNAP_DIST) {
            edge = edges[0].0.to_string();
        }
    }
    let mut x = cx.clamp(left, (right - w).max(left));
    let mut y = cy.clamp(top, (bottom - h).max(top));
    match edge.as_str() {
        "left" => x = left,
        "right" => x = right - w,
        "top" => y = top,
        "bottom" => y = bottom - h,
        _ => {}
    }
    window
        .set_size(PhysicalSize::new(w.max(1) as u32, h.max(1) as u32))
        .map_err(|e| e.to_string())?;
    window
        .set_position(PhysicalPosition::new(x, y))
        .map_err(|e| e.to_string())?;
    // 先显示再设缩放：窗口隐藏时 WebView2 可能忽略 zoom，导致页面按系统 DPI 放大一倍被裁掉。
    window.show().map_err(|e| e.to_string())?;
    window.set_zoom(1.0).map_err(|e| e.to_string())?;
    Ok(json!({"x": x, "y": y, "w": w, "h": h, "edge": edge, "scale": scale}))
}

#[tauri::command]
pub async fn task_card(
    app: AppHandle,
    window: WebviewWindow,
    op: String,
    p: Value,
) -> Result<Value, String> {
    if window.label() != "main" && window.label() != LABEL {
        return Err("仅限驾驶舱本地窗口".into());
    }
    if op == "show" {
        show(&app)?;
        return Ok(Value::Null);
    }
    if op == "close" {
        close(&app)?;
        return Ok(Value::Null);
    }
    if window.label() != LABEL {
        return Err("请从任务卡片操作".into());
    }
    match op.as_str() {
        "layout" => layout(&window, &p),
        "drag" => {
            window.start_dragging().map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "live_tasks" | "open" => {
            let port = crate::agentfind::agentfind_port().await?;
            tauri::async_runtime::spawn_blocking(move || {
                let base = format!("http://127.0.0.1:{port}");
                // 只连本机回环，不能让系统代理劫持本地会话数据。
                let http = ureq::AgentBuilder::new()
                    .try_proxy_from_env(false)
                    .redirects(0)
                    .timeout(Duration::from_secs(8))
                    .build();
                let res = if op == "live_tasks" {
                    http.get(&format!("{base}/api/live-tasks")).call()
                } else {
                    let sid = p["sid"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() < 240)
                        .ok_or("会话 ID 无效")?;
                    http.post(&format!("{base}/api/open"))
                        .set("X-Requested-With", "agentfind")
                        .send_json(json!({"sid": sid}))
                }
                .map_err(|e| format!("AgentFind 请求失败：{e}"))?;
                let data: Value = res.into_json().map_err(|_| "AgentFind 返回格式无效")?;
                if let Some(msg) = data["error"].as_str() {
                    return Err(msg.to_owned());
                }
                Ok(data)
            })
            .await
            .map_err(|e| e.to_string())?
        }
        _ => Err("未知任务卡片操作".into()),
    }
}
