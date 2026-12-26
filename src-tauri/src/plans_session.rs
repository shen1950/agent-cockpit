//! 订阅套餐的**共享会话罐**：所有套餐共用一个隐藏 WebView2 窗口（平时停 about:blank），
//! cookie 按域共存于同一个 profile（webprofile/plans-shared），取数用 CookieManager
//! **免加载**读 cookie 交给 ureq 发请求——不加载官网页面、不跑官网 JS，稳态几乎零 CPU。
//! 只有登录或会话失效时才把窗口导航到厂商页面；登完停回 blank。
//! 读到的整罐 cookie 按域存档到 session-jar.json，顶住「重启丢内存态 cookie」。
//!
//! 限制（有意为之）：同一厂商两个账号不能共存于一个罐（cookie 按域覆盖）；
//! 真要多号同厂商时再为那一家单开一罐，不在本期做。

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use tauri::Manager;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const JAR_LABEL: &str = "plans-jar";
pub const BLANK: &str = "about:blank";

static HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

pub fn set_handle(h: tauri::AppHandle) {
    let _ = HANDLE.set(h);
}

pub fn handle() -> Result<&'static tauri::AppHandle, String> {
    HANDLE.get().ok_or_else(|| "驾驶舱还没初始化共享会话罐".to_string())
}

pub fn profile_dir() -> PathBuf {
    crate::registry::base_dir().join("webprofile").join("plans-shared")
}

pub fn archive_file() -> PathBuf {
    profile_dir().join("session-jar.json")
}

/// cookie 作用域按主机名分（罐里不同厂商域名互不干扰）。
pub fn domain_of(url: &str) -> String {
    tauri::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}

pub fn cookie_header(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 合并两份 Cookie 头：**按名逐个取**，罐里有的用罐里的（新鲜），罐里没有的留住存档里的。
///
/// 为什么不能整份覆盖：控制台的 `authorization` 会被清掉/过期，而罐里还留着
/// `jsh_t_c_e`、`UM_distinctid` 这类统计 Cookie——罐于是「非空」，整份覆盖存档就把
/// 唯一一份好会话冲掉了，之后罐里再读不到会话，就再也回不来了（2026-12-23 实测：
/// 蚂蚁 MaaS 一直报「会话已过期」，而 Magpie 那边同一账号的会话一直有效）。
pub fn merge_cookie_headers(jar: &str, stored: &str) -> String {
    let jar_map: BTreeMap<String, String> = cookie_header_pairs(jar);
    let stored_map: BTreeMap<String, String> = cookie_header_pairs(stored);
    let mut out: BTreeMap<String, String> = stored_map;
    for (name, value) in jar_map {
        out.insert(name, value);
    }
    out.into_iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Cookie 头拆成「名 → 值」。同名后者覆盖前者（罐里的那份是新的）。
fn cookie_header_pairs(header: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for part in header.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once('=') {
            Some((name, value)) => {
                out.insert(name.trim().to_owned(), value.trim().to_owned());
            }
            None => {
                out.insert(part.to_owned(), String::new());
            }
        }
    }
    out
}

/// 来源选择：共享罐优先，回退手抄/保管箱那份，都没有则 none。
pub fn choose_cookie<'a>(jar: &'a str, stored: &'a str) -> (&'static str, &'a str) {
    if !jar.trim().is_empty() {
        ("shared", jar)
    } else if !stored.trim().is_empty() {
        ("stored", stored)
    } else {
        ("none", "")
    }
}

pub fn archive_serialize(map: &BTreeMap<String, String>) -> String {
    serde_json::to_string_pretty(map).unwrap_or_default()
}

pub fn archive_parse(text: &str) -> BTreeMap<String, String> {
    serde_json::from_str(text).unwrap_or_default()
}

#[cfg(test)]
static JAR_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

#[cfg(test)]
pub fn set_jar_override(v: Option<String>) {
    *JAR_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = v;
}

/// 取某域的共享罐 cookie；测试用 override，真机走 WebView2 CookieManager。
pub fn jar_cookie_for(url: &str) -> String {
    #[cfg(test)]
    {
        if let Some(v) = JAR_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return v;
        }
    }
    let _ = url;
    #[cfg(windows)]
    {
        if let Some(h) = HANDLE.get() {
            return read_jar_cookie(h, url).unwrap_or_default();
        }
    }
    String::new()
}

/// 整罐存档按域取/存：重启后内存态 cookie 没了，先凭存档顶住，失效再提示重登。
pub fn load_archive_domain(url: &str) -> String {
    let text = std::fs::read_to_string(archive_file()).unwrap_or_default();
    archive_parse(&text).get(&domain_of(url)).cloned().unwrap_or_default()
}

pub fn save_archive_domain(url: &str, jar: &str) {
    let text = std::fs::read_to_string(archive_file()).unwrap_or_default();
    let mut m = archive_parse(&text);
    m.insert(domain_of(url), jar.to_string());
    let _ = std::fs::create_dir_all(profile_dir());
    let _ = std::fs::write(archive_file(), archive_serialize(&m));
}

#[cfg(windows)]
pub fn ensure_jar(app: &tauri::AppHandle) -> Result<(), String> {
    if app.get_webview_window(JAR_LABEL).is_some() {
        return Ok(());
    }
    let dir = profile_dir();
    let _ = std::fs::create_dir_all(&dir);
    let blank: tauri::Url = BLANK.parse().map_err(|e| format!("{e}"))?;
    let win = tauri::WebviewWindowBuilder::new(app, JAR_LABEL, tauri::WebviewUrl::External(blank))
        .title("订阅套餐共享会话")
        .inner_size(900.0, 700.0)
        .data_directory(dir)
        // 先建再藏：某些版本 visible(false) 不创建底层 webview，cookie 就读不到
        .visible(true)
        .build()
        .map_err(|e| format!("共享会话罐打不开：{e}"))?;
    win.hide().map_err(|e| format!("共享会话罐藏不起来：{e}"))?;
    Ok(())
}

#[cfg(windows)]
pub fn read_jar_cookie(app: &tauri::AppHandle, url: &str) -> Result<String, String> {
    ensure_jar(app)?;
    let win = app.get_webview_window(JAR_LABEL).ok_or("共享会话罐窗口不在")?;
    let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<(String, String)>, String>>();
    let uri = url.to_string();
    win.with_webview(move |pw| {
        let _ = unsafe { start_cookie_read(pw.controller(), &uri, tx) };
    })
    .map_err(|e| format!("读不到共享会话罐：{e}"))?;
    let pairs = rx
        .recv_timeout(std::time::Duration::from_secs(6))
        .map_err(|_| "等共享罐 cookie 超时（窗口还没起来）".to_string())?
        .map_err(|e| format!("取共享罐 cookie 失败：{e}"))?;
    let jar = cookie_header(&pairs);
    if !jar.is_empty() {
        // 存档按名合并：罐里新读到的覆盖存档里的，罐里没有的（会话 cookie 过期后
        // 会被清掉）留住存档里那份——整份覆盖会把唯一一份好会话冲掉。
        let merged = merge_cookie_headers(&jar, &load_archive_domain(url));
        save_archive_domain(url, &merged);
        return Ok(merged);
    }
    // 罐是空的＝没登录：不傻等，回落存档
    Ok(load_archive_domain(url))
}

#[cfg(windows)]
pub fn open_login(app: &tauri::AppHandle, url: &str) -> Result<String, String> {
    ensure_jar(app)?;
    let win = app.get_webview_window(JAR_LABEL).ok_or("共享会话罐窗口不在")?;
    let target: tauri::Url = url.parse().map_err(|_| "登录地址解析失败".to_string())?;
    // ⚠ **先 show 再 navigate**（2026-12-20 老师报「打开窗口是白色」）。
    //
    // 原来顺序是 navigate → show。而 `park()` 会把窗口导航到 about:blank 再 hide，
    // 隐藏中的 WebView2 渲染进程会被 Chromium 降频/冻结；此时下发的 navigate
    // 常常停在"已受理但未渲染"的状态，`show()` 上来就是一整片白 ——
    // 标题栏对（窗口在）、内容空（没画），正是老师截图那样。
    // 反过来先 show 让渲染进程先活过来，再导航，页面才有机会真正画出来。
    let _ = win.show();
    let _ = win.set_focus();
    // 窗口本来就停在这个地址（比如刚从 blank 恢复失败、或者用户重复点）时，
    // navigate 到同一 URL 在 WebView2 上是**空操作**，白屏会一直留着 → 强制重载。
    let here = win.url().ok();
    let same = here.as_ref().map(|u| u.as_str() == target.as_str()).unwrap_or(false);
    if same {
        let _ = win.eval("location.reload()");
    } else {
        win.navigate(target).map_err(|e| format!("导航到登录页失败：{e}"))?;
    }
    Ok("已打开共享会话登录窗：在里面登录一次，回驾驶舱点刷新即可；取数成功后窗口会自动停回空白。".into())
}

#[cfg(windows)]
pub fn park(app: &tauri::AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(JAR_LABEL) {
        if let Ok(blank) = BLANK.parse::<tauri::Url>() {
            let _ = win.navigate(blank);
        }
        let _ = win.hide();
    }
    Ok(())
}

/// 从共享会话窗的 **localStorage** 里读一个键。
///
/// 为什么不能只靠 cookie：Sub2API / New API 系的中转站把访问令牌放在
/// `localStorage.auth_token`，**不是 httpOnly cookie**——CookieManager 那一套
/// 在这里一个字节都读不到（`Authorization header is required` 就是这么来的）。
/// 所以登录完成后必须走一次 `eval` 在页面上下文里取。
///
/// 只在窗口已经停在目标站点时读（跨域 eval 会被 WebView2 拒），
/// 读不到就明确报「先去登录」，不返回空串让调用方误以为「拿到了空 token」。
#[cfg(windows)]
pub fn read_local_storage(app: &tauri::AppHandle, url: &str, key: &str) -> Result<String, String> {
    ensure_jar(app)?;
    let win = app.get_webview_window(JAR_LABEL).ok_or("共享会话罐窗口不在")?;
    let want = domain_of(url);
    let cur = win.url().map_err(|e| format!("读不到会话窗地址：{e}"))?;
    let have = cur.host_str().unwrap_or("").to_string();
    // ⚠ **这里绝对不导航**。
    //
    // 曾经写成「域名不匹配就悄悄导航回目标站点」，结果成了 2026-12-14 的灾难：
    // 轮询每 3 秒为每个等待中的站调用一次本函数，于是共用的登录窗被反复
    // 导航到不同站点 —— 页面永远加载不完（用户看到"窗口一两分钟才弹出来"），
    // 而且她刚登录完就被下一次导航踢走（"明明已经登录了却读不到登录态"）。
    //
    // 规则：读 = 纯读。要导航只能在用户亲手点「登录」那一下，由
    // `relay_setup::advance(manual=true)` 显式调用 `open_login` 完成。
    if want.is_empty() || have != want {
        return Err(format!(
            "会话窗当前停在 {have}，不是 {}——不能跨站读登录态（需要先在那个站点登录）",
            if want.is_empty() { "目标站点" } else { &want }
        ));
    }
    let literal = serde_json::to_string(key).unwrap_or_else(|_| "\"auth_token\"".into());
    let script = format!("JSON.stringify(localStorage.getItem({literal}))");
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    win.eval_with_callback(&script, move |v| {
        let _ = tx.send(v);
    })
    .map_err(|e| format!("读会话窗 localStorage 失败：{e}"))?;
    let raw = rx
        .recv_timeout(std::time::Duration::from_secs(6))
        .map_err(|_| "等会话窗响应超时（页面还没加载完？）".to_string())?;
    // eval 回的是 JSON 字符串字面量：`"eyJhbGci..."` 或 `null`
    let token = clean_local_storage_token(&raw);
    if token.is_empty() {
        return Err(format!(
            "站点 {} 的 localStorage 里没有 {key}——确认已经在这个站登录过",
            if want.is_empty() { "(未知)" } else { &want }
        ));
    }
    Ok(token)
}

/// **一次 eval 读多个键**（2026-12-15 老师：「点了我已登录之后，反应非常慢」）。
///
/// 原来 `advance` 连着调三次 `read_local_storage`（auth_token / refresh_token / auth_user），
/// 每次都要 `eval_with_callback` 往返一次、最坏等 6 秒 → **三次最坏 18 秒**。
/// 这里把 N 个键合成一个对象一次读回来，**一次往返**搞定。
///
/// 语义不变：仍然是纯读、绝不导航；域名不匹配照旧报错。
/// 取不到的键在结果里是空串，由调用方自己决定要不要用。
#[cfg(windows)]
pub fn read_local_storage_many(
    app: &tauri::AppHandle,
    url: &str,
    keys: &[&str],
) -> Result<HashMap<String, String>, String> {
    ensure_jar(app)?;
    let win = app.get_webview_window(JAR_LABEL).ok_or("共享会话罐窗口不在")?;
    let want = domain_of(url);
    let cur = win.url().map_err(|e| format!("读不到会话窗地址：{e}"))?;
    let have = cur.host_str().unwrap_or("").to_string();
    if want.is_empty() || have != want {
        return Err(format!(
            "会话窗当前停在 {have}，不是 {}——不能跨站读登录态（需要先在那个站点登录）",
            if want.is_empty() { "目标站点" } else { &want }
        ));
    }
    // 一次拿全部：{键名: localStorage.getItem(键名)}
    let names: Vec<String> = keys
        .iter()
        .map(|k| serde_json::to_string(k).unwrap_or_else(|_| "\"\"".into()))
        .collect();
    let script = format!(
        "(()=>{{const o={{}};for(const k of [{}]){{const v=localStorage.getItem(k);o[k]=(v===null||v===undefined)?'':String(v);}}return JSON.stringify(o);}})()",
        names.join(",")
    );
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    win.eval_with_callback(&script, move |v| {
        let _ = tx.send(v);
    })
    .map_err(|e| format!("读会话窗 localStorage 失败：{e}"))?;
    let raw = rx
        .recv_timeout(std::time::Duration::from_secs(6))
        .map_err(|_| "等会话窗响应超时（页面还没加载完？）".to_string())?;
    // eval 回的可能是字符串字面量（再 parse 一层），也可能已经是对象
    let outer: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let obj = match &outer {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        other => other.clone(),
    };
    let mut out = HashMap::new();
    if let Some(o) = obj.as_object() {
        for (k, v) in o {
            let s = v.as_str().unwrap_or("").trim().to_string();
            // 假令牌（字符串 "null"/"undefined"）按没读到处理
            if s.is_empty() || s == "null" || s == "undefined" {
                continue;
            }
            out.insert(k.clone(), s.trim_start_matches("Bearer ").trim().to_string());
        }
    }
    Ok(out)
}

/// 把 `eval(JSON.stringify(localStorage.getItem(k)))` 的返回值清成真令牌。
///
/// 抽成纯函数是为了能单测（原逻辑埋在 WebView 调用里，测不到）。
/// 取不到时返回空串，调用方据此报「还没登录」。
fn clean_local_storage_token(raw: &str) -> String {
    let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    // `eval_with_callback` 的返回值在不同 Tauri 版本里有时会带上多余的引号
    // （`"eyJ..."`），直接塞进 `Authorization: Bearer` 就是一个 401。
    // 顺手去掉手抄时可能带上的 `Bearer ` 前缀。
    let token = parsed
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim_start_matches("Bearer ")
        .trim()
        .to_string();
    // ⚠ **`"null"` / `"undefined"` 是「没登录」，不是令牌**（2026-12-14 openminds）。
    //
    // `localStorage.getItem(k)` 取不到时返回 JS 的 `null`，
    // 外面套的 `JSON.stringify(...)` 把它变成**字符串** `"null"`；
    // 再经 eval_with_callback 的双层编码，`parsed.as_str()` 拿到的就是 `null` 这四个字母。
    // 只去引号、不认这两个词，就会把假令牌存进保管箱：
    //   实测 openminds 的 token 长度=4、内容="null"，另三站都是 388 字的 JWT。
    // 后果：登录那步"成功"（step=4、token_ref 有值），但每次请求都 401，
    // 401 又被当成令牌失效去重登，重登再存一次 "null" —— 死循环。
    if token == "null" || token == "undefined" {
        return String::new();
    }
    token
}

#[cfg(not(windows))]
pub fn read_local_storage(_app: &tauri::AppHandle, _url: &str, _key: &str) -> Result<String, String> {
    Err("只有 Windows 上的 WebView2 能读 localStorage".into())
}

#[cfg(not(windows))]
pub fn read_local_storage_many(
    _app: &tauri::AppHandle,
    _url: &str,
    _keys: &[&str],
) -> Result<HashMap<String, String>, String> {
    Err("只有 Windows 上的 WebView2 能读 localStorage".into())
}

/// 会话窗当前停在哪个域名（拿不到就是空串）。
///
/// 判断「要不要重新导航」必须靠它：轮询每隔几秒推进一次，如果每次都 navigate 到
/// /login，**用户正在输的账号密码会被整页刷新冲掉**（2026-12-13 差点这么发出去）。
/// 只有窗口不在目标站点时才导航一次，已经在那儿就什么都不做。
#[cfg(windows)]
pub fn current_host(app: &tauri::AppHandle) -> String {
    ensure_jar(app)
        .ok()
        .and_then(|_| app.get_webview_window(JAR_LABEL))
        .and_then(|w| w.url().ok())
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

#[cfg(not(windows))]
pub fn current_host(_app: &tauri::AppHandle) -> String {
    String::new()
}

/// 只负责"发起"取 cookie，绝不在闭包里等结果：完成回调靠 UI 线程消息泵派发，
/// 而 with_webview 的闭包正跑在 UI 线程上——在里头等＝自己等自己，必然超时。
#[cfg(windows)]
unsafe fn start_cookie_read(
    controller: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
    uri: &str,
    tx: std::sync::mpsc::Sender<Result<Vec<(String, String)>, String>>,
) -> Result<(), String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_2, ICoreWebView2CookieList};
    use webview2_com::{take_pwstr, GetCookiesCompletedHandler};
    use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};

    let webview: ICoreWebView2_2 = controller
        .CoreWebView2()
        .map_err(|e| format!("窗口还没就绪：{e}"))?
        .cast()
        .map_err(|e| format!("这个 WebView2 版本取不到 cookie：{e}"))?;
    let manager = webview.CookieManager().map_err(|e| format!("CookieManager：{e}"))?;
    let h = HSTRING::from(uri);
    manager
        .GetCookies(
            PCWSTR::from_raw(h.as_ptr()),
            &GetCookiesCompletedHandler::create(Box::new(move |code, list: Option<ICoreWebView2CookieList>| {
                let out = (|| -> Result<Vec<(String, String)>, String> {
                    code.map_err(|e| format!("{e}"))?;
                    let list = list.ok_or("没有返回 cookie 列表")?;
                    let mut count: u32 = 0;
                    list.Count(&mut count).map_err(|e| format!("{e}"))?;
                    let mut v = Vec::with_capacity(count as usize);
                    for i in 0..count {
                        let c = list.GetValueAtIndex(i).map_err(|e| format!("{e}"))?;
                        let mut name = PWSTR::null();
                        c.Name(&mut name).map_err(|e| format!("{e}"))?;
                        let name = take_pwstr(name);
                        let mut value = PWSTR::null();
                        c.Value(&mut value).map_err(|e| format!("{e}"))?;
                        let value = take_pwstr(value);
                        v.push((name, value));
                    }
                    Ok(v)
                })();
                let _ = tx.send(out);
                Ok(())
            })),
        )
        .map_err(|e| format!("GetCookies：{e}"))?;
    Ok(())
}

#[cfg(not(windows))]
pub fn ensure_jar(_app: &tauri::AppHandle) -> Result<(), String> {
    Err("只有 Windows 上的 WebView2 能建共享会话罐".into())
}#[cfg(not(windows))]
pub fn read_jar_cookie(_app: &tauri::AppHandle, _url: &str) -> Result<String, String> {
    Err("只有 Windows 上的 WebView2 能读共享会话罐".into())
}
#[cfg(not(windows))]
pub fn open_login(_app: &tauri::AppHandle, _url: &str) -> Result<String, String> {
    Err("只有 Windows 上的 WebView2 能开登录窗".into())
}
#[cfg(not(windows))]
pub fn park(_app: &tauri::AppHandle) -> Result<(), String> {
    Err("只有 Windows 上的 WebView2 能停共享会话罐".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_source_prefers_shared_jar_then_stored() {
        assert_eq!(choose_cookie("a=1", "b=2"), ("shared", "a=1"));
        assert_eq!(choose_cookie("  ", "b=2"), ("stored", "b=2"));
        assert_eq!(choose_cookie("", ""), ("none", ""));
    }

    #[test]
    fn cookie_header_joins_pairs() {
        let pairs = vec![("a".to_string(), "1".to_string()), ("b".to_string(), "2".to_string())];
        assert_eq!(cookie_header(&pairs), "a=1; b=2");
        assert_eq!(cookie_header(&[]), "");
    }

    /// **残缺的罐不许冲掉存档里的好会话**（2026-12-23 蚂蚁 MaaS 实测踩到）。
    ///
    /// 控制台的会话 cookie 过期后会被清掉，罐里却还留着 `jsh_t_c_e` 这类统计 cookie——
    /// 罐于是「非空」，整份覆盖存档就把唯一一份 `authorization` 冲掉了，之后再也回不来。
    #[test]
    fn a_thin_jar_does_not_overwrite_a_good_session_in_the_archive() {
        let jar = "jsh_t_c_e=abc; UM_distinctid=xyz";
        let stored = "authorization=GOOD; jsh_t_c_e=old";
        let merged = merge_cookie_headers(jar, stored);
        // 罐里有的用罐里的，罐里没有的留住存档里的
        assert!(merged.contains("authorization=GOOD"), "{merged}");
        assert!(merged.contains("UM_distinctid=xyz"), "{merged}");
        assert!(merged.contains("jsh_t_c_e=abc"), "同名取罐里的新值：{merged}");
        assert!(!merged.contains("jsh_t_c_e=old"), "{merged}");
    }

    #[test]
    fn merge_keeps_the_new_jar_value_for_the_same_name() {
        let merged = merge_cookie_headers("authorization=NEW", "authorization=OLD; keep=1");
        assert!(merged.contains("authorization=NEW"), "{merged}");
        assert!(merged.contains("keep=1"), "{merged}");
        assert!(!merged.contains("OLD"), "{merged}");
    }

    #[test]
    fn domain_of_uses_host_not_path() {
        assert_eq!(domain_of("https://longcat.chat/api/pay/x"), "longcat.chat");
        assert_eq!(domain_of("https://maas.unisound.com/manager/u-plan"), "maas.unisound.com");
        assert_eq!(domain_of("not a url"), "");
    }

    #[test]
    fn jar_archive_roundtrips_per_domain() {
        let mut m = BTreeMap::new();
        m.insert("longcat.chat".to_string(), "passport_token_key=abc; x=1".to_string());
        m.insert("maas.unisound.com".to_string(), "SESSION=zz".to_string());
        let text = archive_serialize(&m);
        let back = archive_parse(&text);
        assert_eq!(back, m);
        assert!(archive_parse("garbage").is_empty());
    }

    /// **没登录时读到的是字符串 "null"，不是令牌**（2026-12-14 openminds）。
    ///
    /// 实测：openminds 存进保管箱的 token 长度=4、内容 "null"，另三站都是 388 字 JWT。
    /// 假令牌一旦入库，登录显示"成功"但每次请求 401 → 重登 → 再存 "null"，死循环。
    #[test]
    fn local_storage_null_is_not_a_token() {
        // JSON.stringify(localStorage.getItem(k)) 在没登录时回 "null"（带引号的字符串）
        assert_eq!(clean_local_storage_token("\"null\""), "", "字符串 null 必须当没登录");
        // 直接回 JS null（不带引号）
        assert_eq!(clean_local_storage_token("null"), "");
        assert_eq!(clean_local_storage_token("\"undefined\""), "");
        assert_eq!(clean_local_storage_token("\"\""), "");
        assert_eq!(clean_local_storage_token(""), "");
        // 双层编码：eval 有时会把整个结果再包一层
        assert_eq!(clean_local_storage_token("\"\\\"null\\\"\""), "");
    }

    #[test]
    fn local_storage_real_token_is_cleaned() {
        // 正常令牌：去掉外层引号
        assert_eq!(clean_local_storage_token("\"eyJhbGciOiJIUzI1NiJ9.abc\""), "eyJhbGciOiJIUzI1NiJ9.abc");
        // 手抄时带了 Bearer 前缀
        assert_eq!(clean_local_storage_token("\"Bearer eyJabc\""), "eyJabc");
        // 带空白
        assert_eq!(clean_local_storage_token("\"  eyJabc  \""), "eyJabc");
    }
}