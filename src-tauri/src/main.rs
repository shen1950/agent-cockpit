#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// state.rs 那份 instances 输出是一个大 json!，额度块又新加了几个字段，
// 默认 128 层递归展开不下
#![recursion_limit = "256"]

mod agenthub;
mod appcache;
mod ai;
mod brand;
mod antigravity;
mod antigravity_l10n;
mod asproxy;
mod authpack;
mod checkin;
mod chatgpt;
mod cliauth;
mod codexcatalog;
mod commands;
mod client_connect;
mod claude_gateway;
mod agentfind;
mod companion;
mod task_card;
mod discover;
mod doubao;
mod expiry;
mod expiry_ledger;
// 外部扩展（插件 / 技能 / MCP）盘点与管理，见 extensions.rs 文件头
mod extensions;
mod gateway;
mod gateway_cleanup;
mod gateway_cost;
mod gateway_monitor;
mod gateway_dispatch;
mod gateway_routes;
mod gateway_vision;
mod httpclient;
mod icons;
mod identity;
mod ingress;
mod inject;
mod software_probe;
mod agent_capabilities;
mod installation_watch;
mod inventory;
mod keys;
mod local_quota;
mod lifecycle;
mod machine;
mod mmproxy;
mod model_caps;
mod opencode;
mod pawbridge;
// 订阅套餐（coding plan）的额度：和「Agent 实例」「密钥站点」并列的第三种实体，
// 理由见 plans.rs 文件头
mod plans;
mod plans_session;
mod procs;
mod proxy;
mod proxy_ledger;
mod qproxy;
mod qwbridge;
mod quota;
mod quota_ledger;
mod registry;
mod remote;
mod remote_tunnel;
mod secrets;
mod settings;
mod shelllink;
mod shell_identity;
mod space;
mod state;
mod storage;
// 中转站（Sub2API / New API 系）的签到与额度：见 relay.rs 文件头
mod relay;
// 中转站「点一次就接上」的自动流程：见 relay_setup.rs 文件头
mod relay_setup;
mod swap;
// Trae CN 浏览器授权登录（脱离客户端登录态）：见 trae_auth.rs 文件头
mod trae_auth;
mod weblogin;
mod traeproxy;
mod usage;
mod usage_dashboard;
mod wb_free_quota;
mod wbproxy;
mod webquota;
mod qoder_account;
mod zcode;
mod zcproxy;

use std::time::Duration;

use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::Manager;
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

const TRAY_ID: &str = "cockpit-tray";

/// 命令行归位：`AgentCockpit.exe --rehome <产品id> <账号名> [--force]`。
/// release 产物是没有控制台的 GUI 程序，所以报告除了往 stdout 写一份，
/// 还追加到数据根的 rehome.log，跑完用退出码 0/1 表成败。
fn cli_rehome() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let at = args.iter().position(|a| a == "--rehome")?;
    let rest = &args[at + 1..];
    if rest.len() < 2 {
        report("用法：--rehome <产品id> <账号名> [--force]".into());
        return Some(2);
    }
    storage::ensure_first_run();
    secrets::load();
    let force = rest.iter().any(|a| a == "--force");
    let (ok, msg) = swap::rehome(&rest[0], &rest[1], force);
    report(format!("{}: {}", if ok { "OK" } else { "FAIL" }, msg));
    Some(if ok { 0 } else { 1 })
}

fn report(line: String) {
    println!("{line}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(registry::base_dir().join("rehome.log"))
    {
        let _ = writeln!(f, "{line}");
    }
}

fn main() {
    // 两件事必须排在最前面：panic 钩子（release 是 GUI 程序，没有控制台，
    // 不接钩子的话 panic 只印到没人看得见的 stderr）和这次启动的记录。
    // 放在 --rehome 分支之前，命令行那条路同样要留痕。
    lifecycle::install_panic_hook();
    lifecycle::start();
    if let Err(error) = shell_identity::process() { lifecycle::note(&error); }
    if let Some(code) = cli_rehome() {
        lifecycle::why(&format!("命令行 --rehome 跑完，退出码 {}", code));
        lifecycle::exit();
        std::process::exit(code);
    }
    // 客户端升级后，账号 config.toml 里指向旧 cua_node 目录的绝对路径会失效，
    // 客户端找不到 node_repl.exe 就重新解压 232 MB（3 分钟未响应）。
    // 启动前会自动修；这个命令行入口用于升级后手动修一次。
    if std::env::args().any(|a| a == "--fix-runtime-paths") {
        let result = procs::repair_all_runtime_paths();
        lifecycle::why(&format!("命令行 --fix-runtime-paths：{}", result));
        println!("{}", result);
        lifecycle::exit();
        std::process::exit(if result["ok"].as_bool() == Some(true) { 0 } else { 1 });
    }
    // Explicit repair action; do not recreate a deliberately deleted desktop link on every launch.
    if std::env::args().any(|a| a == "--create-desktop-shortcut") {
        storage::ensure_first_run();
        let state = shelllink::status();
        let occupied = state["desktop"]["exists"].as_bool() == Some(true)
            && state["desktop"]["ours"].as_bool() != Some(true);
        let result = if occupied {
            serde_json::json!({"ok":false,"msg":"桌面同名快捷方式指向其他程序，未覆盖"})
        } else if state["ok"].as_bool() == Some(true) { shelllink::create("desktop") } else { state };
        let success = result["ok"].as_bool() == Some(true);
        lifecycle::why(if success { "已创建桌面快捷方式" } else { "创建桌面快捷方式失败" });
        lifecycle::exit();
        std::process::exit(if success {0} else {1});
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // `--quit`：部署换 exe 前请正在跑的这个实例自己走正常退出路径。
            // 以前部署脚本直接 Stop-Process，WebView2 的 Local Storage（LevelDB）尾部
            // 只落半条记录，下次启动恢复报 checksum mismatch 把尾部丢掉，于是"今天已提醒"
            // 之类的标记每次都被当成没写过（2026-12-03 每天弹 7 次的根子）。
            if argv.iter().any(|a| a == "--quit") {
                lifecycle::why("命令行 --quit");
                lifecycle::note("收到 --quit，按正常退出路径收尾");
                app.exit(0);
                return;
            }
            // 已在运行：把窗口唤到前台；开机自启的静默实例不打扰
            if argv.iter().any(|a| a == "--minimized") {
                return;
            }
            show_main(app);
        }))
        .manage(commands::AppState {
            proxy: proxy::Proxy::shared(),
        })
        .setup(|app| {
            // `--quit` 是发给"已经在跑的那个实例"的信号，真正处理它的是上面
            // single-instance 回调。能走到这里说明本机根本没有别的实例，
            // 别为一句退出指令去开窗口、解锁保管箱、起托盘。
            if std::env::args().any(|a| a == "--quit") {
                lifecycle::why("命令行 --quit，但没有运行中的实例");
                lifecycle::exit();
                std::process::exit(0);
            }
            // 官网额度要开一个自己的登录窗口，得先拿到 AppHandle
            webquota::set_app(app.handle().clone());
            // 订阅套餐共享会话罐也要这份 handle：取数线程靠它免加载读 cookie
            plans_session::set_handle(app.handle().clone());
            // Web 远程控制同理：/api/action 要从 HTTP 线程回到这份 AppState 上分发。
            // 注意这里**不启动监听**——同 8788 反代，开着端口这件事必须由用户显式点开
            remote::set_app(app.handle().clone());
            // 还没安家的话先按盘况挑位置（系统盘满了不该再往上堆十几 GB），再建目录
            storage::ensure_first_run();
            registry::ensure_dirs();
            // 保管箱先解锁到内存（没设主密码就是 DPAPI 直接解），再把散落的明文收进去
            secrets::load();
            commands::sweep_plaintext();
            // 官网取数入口删掉的产品（WorkBuddy），档案里残留的「去官网登录」提示
            // 会指着一颗不存在的按钮，启动时清掉
            webquota::sweep_stale_web_errors();
            if let Err(error) = zcode::migrate_registered() { lifecycle::note(&format!("ZCode 账号登记：{error}")); }
            // 开机先把「换号记录 vs 磁盘上的 junction」对一遍：两者脱节的后果不是显示错，
            // 是目标程序直接起不来（默认入口指着已删除的账号目录）。放在建托盘之前，
            // 让第一次 get_state 就能带上体检结果。
            swap::self_check();
            if let Some(w) = app.get_webview_window("main") {
                if let Err(error) = shell_identity::window(&w) { lifecycle::note(&error); }
            }
            build_tray(app.handle())?;
            // 窗口配置为 visible:false，由这里显式决定显示还是静默驻留托盘：
            // 继承父进程 STARTUPINFO 会让某些启动方式下窗口以最小化出现
            let minimized = std::env::args().any(|a| a == "--minimized");
            if !minimized {
                if let Some(w) = app.get_webview_window("main") {
                    // 任务栏/窗口图标：不设置的话 Windows 会显示默认占位图
                    let _ = w.set_icon(tauri::include_image!("icons/128x128.png"));
                    let _ = w.show();
                    let _ = w.unminimize();
                    let _ = w.set_focus();
                }
            }
            brand::restore(app.handle());
            // 启动偏好与当前窗口独立。
            if task_card_enabled() {
                let handle = app.handle().clone();
                std::thread::spawn(move || { let _ = task_card::request(&handle, "show"); });
            }
            let handle = app.handle().clone();
            std::thread::spawn(installation_watch::run);
            std::thread::spawn(move || quota_watch_loop(handle));
            // 积分到账监测单独一条线程：30 积分那种服务端按天结算的，几十分钟一轮的
            // 自动取数根本追不上（2026-10-15 她报的正是"昨天 3:50 才到账"）
            let h2 = app.handle().clone();
            std::thread::spawn(move || checkin::arrival_watch_loop(h2));
            // 签到状态也单独一条：不能再挂在额度自动取数后面（见 checkin_loop 注释）
            let h3 = app.handle().clone();
            std::thread::spawn(move || checkin_loop(h3));
            std::thread::spawn(usage_dashboard::watch);
            // 上次退出时客户端还开着，清理没法落盘：这里补做一遍。
            // 只重试台账里记着的那些，不会凭空去动别人的配置。
            let cleanup_handle = app.handle().clone();
            let port = settings::get()["proxy"]["port"]
                .as_u64()
                .unwrap_or(registry::PROXY_PORT as u64) as u16;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(8));
                // 网关没开着时，客户端里指向它的模型就是死条目（上一次没清干净的）；
                // 全量清扫会还原/兜底清理它们；开着时只补做待清理。
                let running = {
                    use tauri::Manager;
                    cleanup_handle.state::<commands::AppState>().proxy.is_running()
                };
                let result = if running {
                    gateway_cleanup::retry_pending(port)
                } else {
                    gateway_cleanup::sweep(port, None)
                };
                for note in result["notes"].as_array().into_iter().flatten() {
                    lifecycle::note(note.as_str().unwrap_or(""));
                }
            });
            // 客户端在清理时还开着，只能等它退出再补：这里每 20 秒看一眼待清理台账。
            std::thread::spawn(move || gateway_cleanup::watch_pending(port));
            // 便携 exe 不进开始菜单就搜不到，而搜不到就没人能进设置去点那个按钮——
            // 启动后自己在后台补一条（要起 PowerShell，不放启动路径上）。
            // 补完顺手把全部外壳入口的图标对齐到当前 brand：桌面/开始菜单里后来新建的、
            // 指到另一份 exe 副本的、被系统重新生成的条目，都会在这一步被拉回同一张图。
            std::thread::spawn(|| {
                shelllink::ensure_start_menu();
                match shelllink::sync_brand_icons() {
                    Ok(0) => {}
                    Ok(n) => lifecycle::note(&format!("外壳图标已同步 {n} 条快捷方式")),
                    Err(e) => lifecycle::note(&format!("外壳图标同步失败：{e}")),
                }
            });
            // 反代**不在启动时自动恢复**：8788 起来就是在把各家账号的模型往外放行，
            // 开机静默监听不是她想要的默认（2026-10-21 她明确要求改成用时自己点）。
            // 要恢复这条得先想清楚：她客户端填的地址连不上时会明说「模型连不上」，
            // 比一个悄悄开着的端口好查。
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            brand::set_brand_icon,
            expiry_ledger::expiry_ledger_sync,
            expiry_ledger::expiry_ledger_read,
            wb_free_quota::wb_free_quota_snapshot,
            commands::get_state,
            commands::get_startup_catalog,
            commands::get_proxy_details,
            commands::startup_painted,
            commands::usage_dashboard,
            commands::usage_request_monitor,
            commands::action,
            antigravity_l10n::antigravity_l10n,
            extensions::extensions_list,
            extensions::extensions_action,
            client_connect::client_gateway,
            agentfind::agentfind_foreground,
            agentfind::agentfind_port,
            companion::desktop_companion,
            task_card::task_card,
            commands::get_meta,
            commands::get_key_plain,
            commands::add_app,
            commands::scan_inventory,
            commands::pick_folder,
            commands::pick_exe,
            commands::remove_app,
            commands::get_settings,
            commands::set_settings,
            commands::set_autostart
        ])
        .build(tauri::generate_context!())
        .expect("Agent 驾驶舱启动失败");
    // RunEvent::Exit 只在正常走完退出流程时触发。所以日志里「有 start、没有配对的 exit」
    // 就说明是被外部结束的——换 exe 的 Stop-Process、任务管理器、系统关机。
    // 这正是 10-20 那次查不出的东西，当时只能靠 bin/ 里回滚件的时间戳反推。
    app.run(|app, event| {
        if let tauri::RunEvent::Exit = event {
            // 退出时反代跟着走，客户端里指向它的模型条目也要走。
            // 这里不能等：事件循环已经要收尾了。跑得完就清掉，
            // 跑不完的部分记进待清理，下次启动或客户端退出时补。
            let state = app.state::<commands::AppState>();
            if state.proxy.is_running() {
                let port = state.proxy.port();
                let _ = state.proxy.stop();
                // 退出只给很短的时间窗：清得完就清，清不完记进待清理。
                let _ = gateway_cleanup::sweep_within(port, None, Duration::from_secs(5));
            }
            task_card::shutdown();
            zcproxy::stop();
            lifecycle::exit();
        }
    });
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if let Err(error) = shell_identity::window(&w) { lifecycle::note(&error); }
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn task_card_enabled() -> bool {
    settings::get()["task_card"]["enabled"].as_bool().unwrap_or(false)
}

struct TrayChecks {
    auto: CheckMenuItem<tauri::Wry>,
    proxy: CheckMenuItem<tauri::Wry>,
}

fn sync_tray(app: &tauri::AppHandle) {
    if let Some(items) = app.try_state::<TrayChecks>() {
        if let Ok(enabled) = app.autolaunch().is_enabled() {
            let _ = items.auto.set_checked(enabled);
        }
        let _ = items.proxy.set_checked(app.state::<commands::AppState>().proxy.is_running());
    }
}

fn build_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开驾驶舱", true, None::<&str>)?;
    let desktop = MenuItem::with_id(app, "desktop_companion", "桌面助手", true, None::<&str>)?;
    // 只有实际就绪的卡片才打勾。
    let task_card_item = CheckMenuItem::with_id(app, "task_card", "显示任务卡片", true, false, None::<&str>)?;
    let clients = Submenu::with_id(app, "chatgpt_windows", "打开 ChatGPT 窗口", true)?;
    refresh_chatgpt_tray(app, &clients)?;
    let rescan = MenuItem::with_id(app, "rescan", "扫描 Agent", true, None::<&str>)?;
    let refresh = MenuItem::with_id(app, "refresh_quota", "立即刷新额度", true, None::<&str>)?;
    let proxy = CheckMenuItem::with_id(app, "proxy", "本地反代", true, false, None::<&str>)?;
    let data_dir = MenuItem::with_id(app, "data_dir", "打开数据目录", true, None::<&str>)?;
    let auto = CheckMenuItem::with_id(app, "autostart", "开机自启", true, false, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    // 换了新版 exe、或程序自己卡住时，从这里重起一次最省事：不用去任务管理器找进程，
    // 也不会把"关窗＝收进托盘"那条习惯路径变成真的退出
    let restart = MenuItem::with_id(app, "restart", "重启应用", true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&open, &desktop, &task_card_item, &clients, &rescan, &refresh, &proxy, &data_dir, &sep, &auto, &sep2, &restart, &quit],
    )?;

    if let Ok(enabled) = app.autolaunch().is_enabled() {
        let _ = auto.set_checked(enabled);
    }
    if let Some(state) = app.try_state::<commands::AppState>() {
        let _ = proxy.set_checked(state.proxy.is_running());
    }

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("Agent 驾驶舱 · 后台监控额度中\n左键单击打开窗口，右键打开菜单")
        .show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    // 左键单击 = 打开主窗口；右键仍弹菜单
    let handle = app.clone();
    builder = builder.on_tray_icon_event(move |_tray, event| {
        if matches!(&event, tauri::tray::TrayIconEvent::Enter { .. }
            | tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Right,
                button_state: tauri::tray::MouseButtonState::Down, ..
            }) {
            sync_tray(&handle);
            task_card::sync_menu();
            let _ = refresh_chatgpt_tray(&handle, &clients);
        }
        if let tauri::tray::TrayIconEvent::Click {
            button: tauri::tray::MouseButton::Left,
            button_state: tauri::tray::MouseButtonState::Up,
            ..
        } = event
        {
            show_main(&handle);
        }
    });

    app.manage(TrayChecks { auto, proxy });
    task_card::register(task_card_item);
    builder = builder.on_menu_event(move |app: &tauri::AppHandle, event| {
        if let Some(name) = chatgpt_tray_account(event.id().as_ref()) {
            let handle = app.clone();
            std::thread::spawn(move || {
                let result = chatgpt::action("chatgpt_show_window", &serde_json::json!({"app":chatgpt::APP,"name":name}));
                if let Some(result) = result.filter(|v| v["ok"] != true) {
                    let message = result["msg"].as_str().unwrap_or("打开窗口失败，请在驾驶舱查看该账号");
                    let _ = handle.notification().builder().title("ChatGPT 窗口").body(message).show();
                    show_main(&handle);
                }
            });
            return;
        }
        match event.id().as_ref() {
            "open" => show_main(app),
            "desktop_companion" => { let h=app.clone();tauri::async_runtime::spawn(async move {if let Err(e)=companion::show(&h,true){lifecycle::note(&e);}}); },
            "task_card" => {
                let h = app.clone();
                std::thread::spawn(move || { let _ = task_card::request(&h, "toggle"); });
            }
            "rescan" => {
                std::thread::spawn(commands::do_rescan);
            }
            "refresh_quota" => {
                std::thread::spawn(autofetch_once);
            }
            "proxy" => {
                let handle = app.clone();
                std::thread::spawn(move || {
                    let running = handle.state::<commands::AppState>().proxy.is_running();
                    let op = if running { "proxy_stop" } else { "proxy_start" };
                    let result = commands::service_action(&handle, &serde_json::json!({"action":op}));
                    let message = match result {
                        Ok(v) if v["ok"] == true => return,
                        Ok(v) => v["msg"].as_str().unwrap_or("操作失败").to_owned(),
                        Err(e) => e,
                    };
                    let _ = handle.notification().builder().title("本地反代").body(message).show();
                });
            }
            "data_dir" => {
                let base = registry::base_dir();
                let _ = space::open_dir(base.to_string_lossy().as_ref());
            }
            "autostart" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Ok(enabled) = handle.autolaunch().is_enabled() {
                        let result = commands::set_autostart(handle.clone(), !enabled).await;
                        if result["ok"] != true {
                            let _ = handle.notification().builder().title("开机自启")
                                .body(result["msg"].as_str().unwrap_or("设置失败")).show();
                        }
                    } else {
                        sync_tray(&handle);
                    }
                });
            }
            // 菜单回调必须先返回：restart() 在主线程直接清理托盘资源，
            // 会重入菜单分发持有的锁，并跳过 single-instance 的 Exit 清理。
            // request_restart() 交给事件循环退出，释放托盘及单实例后再启动。
            "restart" => {
                lifecycle::why("托盘「重启应用」");
                lifecycle::note("已收到托盘重启请求，等待事件循环退出");
                app.request_restart();
            }
            "quit" => {
                lifecycle::why("托盘「退出」");
                app.exit(0)
            }
            _ => {}
        }
    });
    builder.build(app)?;
    Ok(())
}

const CHATGPT_TRAY_PREFIX: &str = "chatgpt_open:";
fn chatgpt_tray_id(name: &str) -> String {
    format!("{CHATGPT_TRAY_PREFIX}{}", secrets::b64_encode(name.as_bytes()))
}
fn chatgpt_tray_account(id: &str) -> Option<String> {
    let encoded = id.strip_prefix(CHATGPT_TRAY_PREFIX)?;
    let name = String::from_utf8(secrets::b64_decode(encoded).ok()?).ok()?;
    if name.is_empty() || registry::bad_account_name(&name).is_some() { return None; }
    Some(name)
}
fn refresh_chatgpt_tray(app: &tauri::AppHandle, submenu: &Submenu<tauri::Wry>) -> tauri::Result<()> {
    while submenu.remove_at(0)?.is_some() {}
    let accounts = registry::load_instances(chatgpt::APP);
    if accounts.is_empty() {
        submenu.append(&MenuItem::with_id(app, "chatgpt_empty", "暂无 ChatGPT 账号", false, None::<&str>)?)?;
    }
    for account in accounts {
        let name = account["name"].as_str().unwrap_or("");
        if name.is_empty() { continue; }
        // IDs carry the exact name; adding, removing and renaming accounts cannot
        // leave a stale index pointing at another account in a long-lived tray.
        submenu.append(&MenuItem::with_id(app, chatgpt_tray_id(name), name, true, None::<&str>)?)?;
    }
    Ok(())
}

#[cfg(test)] mod tray_tests {
    #[test] fn account_menu_ids_preserve_exact_identity() {
        for name in ["API 工作账号", "Plus@example.com", "AIWelink-Pro"] {
            assert_eq!(super::chatgpt_tray_account(&super::chatgpt_tray_id(name)).as_deref(), Some(name));
        }
        assert!(super::chatgpt_tray_account("open").is_none());
        assert!(super::chatgpt_tray_account("chatgpt_open:").is_none());
    }
}

/// 额度刷新与本机程序发现独立运行。
fn quota_watch_loop(app: tauri::AppHandle) {
    std::thread::sleep(Duration::from_secs(20));
    loop {
        let st = settings::get();
        autofetch_once();
        if settings::notify_alerts(&st) {
            notify_alerts(&app);
        }
        let mins = settings::auto_fetch_min(&st);
        // 分段睡眠，让改完间隔后下一轮就生效
        for _ in 0..mins * 4 {
            std::thread::sleep(Duration::from_secs(15));
        }
    }
}

/// 签到状态单独一条循环：**不再挂在额度自动取数后面**。
/// 额度那一轮里只要有一张卡走官网、会话又读不到，光那几次重试就能拖几分钟，
/// 签到状态跟着一起等——表现就是"进签到页要等半天才出状态"（2026-10-15 她报的第 4 条）。
/// 自己一条线程：开机 6 秒先查一次（界面正好起来），之后每 5 分钟一轮，
/// 与 `checkin::stale` 的 300 秒 TTL 对齐。自动领取与到点提醒仍由 `checkin::tick` 把关
/// （它自己看总开关、时间窗、"今天跑过没有"），所以这里只是让它有机会被更及时地调到。
fn checkin_loop(app: tauri::AppHandle) {
    std::thread::sleep(Duration::from_secs(6));
    // 两种节奏：全量查（六家接口，5 分钟一轮）与「登录并领取」的待办（5 秒一轮）。
    // 待办不能等到下一轮全量——她点了「登录并领取」就在盯着那一行，等 5 分钟等于没做
    // （2026-10-17 她说的"我打开之后还要点一次领取，那我要你干什么"）。
    let mut slot = 0u32;
    let mut secret_refreshed = false;
    loop {
        // WorkBuddy 5.6+ keeps its at-rest key in the running desktop client
        // and may rotate the keyblob after an update. This runs off the UI
        // thread; the recovery path validates every candidate against the
        // local keyblob before replacing the DPAPI copy.
        if slot % 60 == 0 {
            if matches!(wbproxy::ensure_local_secret(), Ok(true)) {
                lifecycle::note("WorkBuddy 解密密钥已按本机 keyblob 更新");
                secret_refreshed = true;
            }
        }
        if checkin::want_count() > 0 {
            checkin::poll_wants();
        }
        if slot % 60 == 0 || secret_refreshed {
            secret_refreshed = false;
            let _ = checkin::refresh();
            checkin::tick(&app);
        }
        slot = slot.wrapping_add(1);
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn auto_quota_bound(app_id: &str, meta: &serde_json::Value) -> String {
    let bound = meta["quota_user_id"].as_str().unwrap_or("").trim();
    if !bound.is_empty() { return bound.to_string(); }
    // 旧版妙手解析漏了 data，覆盖掉绑定；已保存的数字会话格仍是原账号 ID。
    // 只恢复这类旧官网档案，取回身份必须与这个 ID 相等后才允许写入。
    let slot = meta["quota_web_slot"].as_str().unwrap_or("");
    if app_id == "catpaw" && meta["quota_detail_source"] == "web"
        && !slot.is_empty() && slot.bytes().all(|b| b.is_ascii_digit()) {
        return slot.to_string();
    }
    String::new()
}

#[test]
fn legacy_catpaw_binding_is_scoped_to_saved_numeric_web_slot() {
    let old = serde_json::json!({"quota_detail_source":"web", "quota_web_slot":"12345"});
    assert_eq!(auto_quota_bound("catpaw", &old), "12345");
    assert_eq!(auto_quota_bound("qoder", &old), "");
    assert_eq!(auto_quota_bound("catpaw", &serde_json::json!({"quota_web_slot":"12345"})), "");
    assert_eq!(auto_quota_bound("catpaw", &serde_json::json!({"quota_detail_source":"web", "quota_web_slot":"account-name"})), "");
    assert_eq!(auto_quota_bound("catpaw", &serde_json::json!({"quota_user_id":"67890", "quota_detail_source":"web", "quota_web_slot":"12345"})), "67890");
}

fn raccoon_due(meta: &serde_json::Value, st: &serde_json::Value, now: f64) -> bool {
    let last = meta["quota_fetched_at"].as_f64().unwrap_or(0.0)
        .max(meta["raccoon_attempt"].as_f64().unwrap_or(0.0));
    st["quota"]["raccoon_sync"] != false && meta["hidden"] != true
        && !auto_quota_bound("raccoon", meta).is_empty()
        && now - last >= settings::auto_fetch_min(st).max(30) as f64 * 60.0
}

#[test]
fn raccoon_timer_is_bound_and_throttled() {
    use serde_json::json;
    let mut m = json!({"quota_user_id":"id","quota_fetched_at":10.0});
    let mut s = json!({"quota":{"auto_fetch_min":10}});
    assert!(!raccoon_due(&m, &s, 1809.0));
    assert!(raccoon_due(&m, &s, 1810.0));
    assert!(!raccoon_due(&json!({}), &s, 9999.0));
    s["quota"]["raccoon_sync"] = json!(false);
    assert!(!raccoon_due(&m, &s, 9999.0));
    m["hidden"] = json!(true);
    assert!(!raccoon_due(&m, &json!({}), 9999.0));
}

fn autofetch_once() {
    // 订阅套餐先刷：它只有一次 HTTP，几秒钟就完。放在最后会被上面几十个账号的
    // 官网读取/重试拖上几分钟（2026-11-23 实测 4 分钟还没轮到），表现成
    // "套餐那张卡一直是旧数"。只刷「联网来源 + 超过间隔没读成」的，
    // 手工登记的一律跳过（没有接口可读，硬刷只会写一条假错误）。
    let mins = settings::auto_fetch_min(&settings::get()).max(5) as f64;
    plans::fetch_due(mins * 60.0);
    for app_def in registry::all_apps() {
        // 能本机直读的产品优先走本机：不联网、拿到的就是客户端里那个真数
        if let Some(store) = local_quota::store_for(&app_def.id) {
            for meta in registry::load_instances(&app_def.id) {
                // 隐藏的号不自动查（她 2026-11-12：隐藏＝先灰掉、别再查也别再自动签；
                // 2026-12-05 首页全量刷新已同一口径，后台循环这里原来漏了）。
                if meta["hidden"].as_bool() == Some(true) {
                    continue;
                }
                if store == "raccoon" {
                    let settings = settings::get();
                    if !raccoon_due(&meta, &settings, now_ts()) { continue; }
                    let Some(name) = meta["name"].as_str() else { continue };
                    let read = local_quota::fetch_for_instance(store, &app_def.id, &meta);
                    // 网络等待期间用户可能对账、关闭同步、换号或删除卡片，只对仍绑定的原卡落账。
                    let _guard = commands::cmd_guard();
                    let Some(mut current) = registry::find_instance(&app_def.id, name) else { continue };
                    if current["quota_user_id"] != meta["quota_user_id"]
                        || current["quota_fetched_at"] != meta["quota_fetched_at"]
                        || current["raccoon_rev"] != meta["raccoon_rev"]
                        || !raccoon_due(&current, &settings::get(), now_ts()) { continue; }
                    match read {
                        Ok(q) if current["quota_user_id"].as_str() == Some(q.user_id.as_str()) => {
                            current = local_quota::apply(&current, &q);
                        }
                        Ok(_) => continue,
                        Err(e) => {
                            current["quota_live_error"] = serde_json::json!(e);
                            current["quota_source"] = serde_json::json!("local-cache");
                        }
                    }
                    current["raccoon_attempt"] = serde_json::json!(now_ts());
                    registry::save_instance(&app_def.id, &current);
                    continue;
                }
                // 只有"累计已用"的产品不进后台自动刷：它是全机共享的，自动写会把
                // 同一个累计数灌进每个账号档案，多账号用户会被误导。要点就点。
                if qoder_account::supports(&app_def.id) {
                    let _ = qoder_account::refresh(&app_def.id, &meta);
                    continue;
                }
                let bound = auto_quota_bound(&app_def.id, &meta);
                // 没绑定过的档案不自动写：否则本机当前登录的那个号会被灌进所有空档案，
                // 看起来像"每个账号余额都一样"。首次绑定必须由用户手动点「从本机读取」。
                if bound.is_empty() {
                    continue;
                }
                // Antigravity 已升级为凭据管理器 OAuth 直调 Google 接口；
                // 若继续落到 local_quota → agenthub.py，旧脚本只读 state.vscdb 且固定返回
                // local-cache + live_error，会把刚刷出的实时额度覆盖成「读不到服务端 · 下面是旧缓存」。
                if app_def.id == crate::antigravity::APP {
                    let name = meta["name"].as_str().unwrap_or("");
                    if !name.is_empty() {
                        let _ = crate::antigravity::refresh_quota(name);
                    }
                    continue;
                }
                // 这张卡的明细本来是官网逐包读进来的，后台就继续走官网：本机那条接口对
                // Qoder 只给「主额度 + 附加包」两个汇总数，每半小时一轮就会把二十几笔逐包
                // 压回一行"到期时间未给出"。守卫挡得住覆盖，挡不住"明细从此再也不更新"。
                // 官网会话掉了才退回本机读数刷汇总数，并把原因记下来让界面提示重新登录。
                if meta["quota_detail_source"].as_str() == Some("web")
                    && webquota::supports(&app_def.id)
                {
                    // 起线程再 join：官网取数要建隐藏窗口、调三次接口，万一在这儿 panic，
                    // 直接跑在循环线程上会把整轮自动取数和临期提醒一起带走
                    let id = app_def.id.clone();
                    let mm = meta.clone();
                    let w = std::thread::spawn(move || webquota::fetch(&id, &mm))
                        .join()
                        .unwrap_or_else(|_| serde_json::json!({ "ok": false, "msg": "官网取数崩了一次" }));
                    if w["ok"].as_bool() == Some(true) {
                        // 防串号同一条规矩：这个号的会话里登成了别人，就不能写进这张卡。
                        // 光跳过不行——卡片会一声不响地停在旧数上，得把原因记下来让它说得出话
                        if w["user_id"].as_str().unwrap_or("") == bound {
                            registry::save_instance(&app_def.id, &webquota::apply(&meta, &w));
                            continue;
                        }
                        let mut m = meta.clone();
                        m["quota_web_error"] = serde_json::json!(format!(
                            "这个号自己的官网窗口里登的是「{}」，不是卡上绑的号",
                            w["account"].as_str().unwrap_or("?")
                        ));
                        registry::save_instance(&app_def.id, &m);
                    } else {
                        let mut m = meta.clone();
                        m["quota_web_error"] = serde_json::json!(
                            w["msg"].as_str().unwrap_or("官网读不到")
                        );
                        registry::save_instance(&app_def.id, &m);
                    }
                }
                // 实例目录里没有它自己的登录数据时读本机当前登录（Qoder 的登录态在 %APPDATA%）；
                // 有独立窗口的卡读它自己的独立档案（多开时默认档案登着别的号）。
                // 能不能写给这张卡由下面的 userId 校验把关——对不上号就 continue，不会串号
                let q = match local_quota::fetch_for_instance(store, &app_def.id, &meta) {
                    Ok(q) => q,
                    Err(_) => continue,   // 这台机器上一个号都没登过 → 不写
                };
                if q.is_usage_only() {
                    break;
                }
                // 档案里登录的不是绑定的那个号：跳过，绝不把 A 号的余额记到 B 号头上
                if bound != q.user_id {
                    continue;
                }
                registry::save_instance(&app_def.id, &local_quota::apply(&meta, &q));
            }
            continue;
        }
        for meta in registry::load_instances(&app_def.id) {
            // 隐藏的号同一口径：别再查（上面本机直读那段同一条规矩）
            if meta["hidden"].as_bool() == Some(true) {
                continue;
            }
            let mut m = meta.clone();
            let mut changed = false;
            let has_source = !meta["quota_adapter"].as_str().unwrap_or("").trim().is_empty()
                || !meta["quota_url"].as_str().unwrap_or("").trim().is_empty();
            if has_source {
                let (left, total, e) = quota::fetch_quota(&meta);
                if e.is_none() {
                    m["credits_left"] = serde_json::json!(left);
                    if total.is_some() {
                        m["credits_total"] = serde_json::json!(total);
                    }
                    m["quota_fetched_at"] = serde_json::json!(now_ts());
                    changed = true;
                }
            }
            // CLI 工具的本地会话用量（Codex / Claude Code）：不依赖官方配额接口
            if app_def.id == "codex" || app_def.id == "claude" {
                let dir = meta["data_dir"].as_str().unwrap_or("");
                if let Some(u) = usage::compute(&app_def.id, dir) {
                    m["usage"] = u;
                    m["usage_fetched_at"] = serde_json::json!(now_ts());
                    changed = true;
                }
                // 按天序列：波形图 / 热力图的数据源。读不到就留旧的那份，
                // 不用 null 覆盖（local_quota 对 trend 也是同样口径）
                if let Some(t) = usage::compute_trend(&app_def.id, dir) {
                    m["quota_trend"] = t;
                    changed = true;
                }
            }
            if changed {
                registry::save_instance(&app_def.id, &m);
            }
        }
    }
    // 官网/中转站 Key 的余额也参与后台自动抓取（两级结构：站点 → 多个 key）
    for (site_id, k) in keys::all_keys() {
        let has_source = !k["quota_adapter"].as_str().unwrap_or("").trim().is_empty()
            || !k["quota_url"].as_str().unwrap_or("").trim().is_empty();
        if !has_source {
            continue;
        }
        let (left, total, e) = keys::fetch_key_quota(&k);
        if e.is_some() {
            continue;
        }
        let mut updated = k.clone();
        updated["left"] = serde_json::json!(left);
        if total.is_some() {
            updated["total"] = serde_json::json!(total);
        }
        updated["fetched_at"] = serde_json::json!(now_ts());
        keys::upsert_key(&site_id, &updated);
    }
}

fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn notify_alerts(app: &tauri::AppHandle) {
    let proxy = app.state::<commands::AppState>().proxy.clone();
    let st = state::home_state(&proxy);
    let alerts = st["alerts"].as_array().cloned().unwrap_or_default();
    if alerts.is_empty() {
        return;
    }
    let worst = &alerts[0];
    let body = format!(
        "{} 笔赠送额度临期，最早 {} 天后过期（{}/{}）",
        alerts.len(),
        worst["days"].as_i64().unwrap_or(0),
        worst["app"].as_str().unwrap_or(""),
        worst["name"].as_str().unwrap_or(""),
    );
    let _ = app
        .notification()
        .builder()
        .title("Agent 驾驶舱")
        .body(body)
        .show();
}
