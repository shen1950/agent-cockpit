//! 中转站「一键登录」：登录 → 识别框架 → 获取令牌 → 读取额度 → 自动签到。
//!
//! 为什么单独一层：用户不该懂「框架」「令牌」「localStorage」这些词。
//! 她要的是「填个网址，点一下，剩下的我自己搞定」。
//! 所以这一层把整条链拆成**可自动推进的步骤**，每一步都能续跑：
//!
//! ```text
//!  step 1  探测框架      GET 几个候选路径，看哪个回 401/200
//!  step 2  开登录窗      导航到 /login，用户在里面登录（这一步需要人）
//!  step 3  等登录完成    轮询 localStorage，auth_token 一出现就算好
//!  step 4  存令牌        写进保管箱（连 refresh_token 一起）
//!  step 5  读额度        用新令牌打状态接口
//!  step 6  自动签到      今天还没签就领一次
//! ```
//!
//! 状态存在 `~/.agent-cockpit/relay-setup.json`，按站点地址索引：
//! 驾驶舱重开、用户中途关了窗、或者她过一会儿才回来点「继续」，都能接着走。

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

/// 每个站点的登录进度。
#[derive(Clone, Default)]
pub struct Progress {
    pub base: String,
    pub framework: String,
    pub label: String,
    pub unit: String,
    pub token_ref: String,
    pub refresh_ref: String,
    /// New API 系签到要的 New-Api-User（数字用户 ID）；从 localStorage.auth_user 里取
    pub user_id: String,
    /// 已完成到哪一步（1..=6）
    pub step: u32,
    pub done: bool,
    pub error: String,
    pub message: String,
    pub amount: Option<f64>,
    pub signed: bool,
}

impl Progress {
    fn to_json(&self) -> Value {
        json!({
            "base": self.base,
            "framework": self.framework,
            "label": self.label,
            "unit": self.unit,
            "token_ref": self.token_ref,
            "refresh_ref": self.refresh_ref,
            "user_id": self.user_id,
            "step": self.step,
            "done": self.done,
            "error": self.error,
            "message": self.message,
            "amount": self.amount,
            "signed": self.signed,
        })
    }

    fn from_json(v: &Value) -> Self {
        Self {
            base: v["base"].as_str().unwrap_or("").to_string(),
            framework: v["framework"].as_str().unwrap_or("").to_string(),
            label: v["label"].as_str().unwrap_or("").to_string(),
            unit: v["unit"].as_str().unwrap_or("").to_string(),
            token_ref: v["token_ref"].as_str().unwrap_or("").to_string(),
            refresh_ref: v["refresh_ref"].as_str().unwrap_or("").to_string(),
            user_id: v["user_id"].as_str().unwrap_or("").to_string(),
            step: v["step"].as_u64().unwrap_or(0) as u32,
            done: v["done"].as_bool().unwrap_or(false),
            error: v["error"].as_str().unwrap_or("").to_string(),
            message: v["message"].as_str().unwrap_or("").to_string(),
            amount: v["amount"].as_f64(),
            signed: v["signed"].as_bool().unwrap_or(false),
        }
    }
}

fn state_path() -> PathBuf {
    #[cfg(test)]
    {
        // 单测不许写真实的 ~/.agent-cockpit/relay-setup.json：cargo test 与运行中的
        // 驾驶舱并发时会把用户刚写进去的登录进度整份覆盖回去（2026-12-22）。
        static P: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        return P
            .get_or_init(|| {
                std::env::temp_dir()
                    .join(format!("cockpit-relay-setup-test-{}.json", std::process::id()))
            })
            .clone();
    }
    #[cfg(not(test))]
    crate::registry::base_dir().join("relay-setup.json")
}

/// 串行化推进：进度文件是 read-modify-write，前端轮询与手动点击可能重叠，
/// 并发跑会互相覆盖（甚至一次请求超时 20 秒、4 秒轮询又起一拍）。
static ADVANCE_LOCK: Mutex<()> = Mutex::new(());

fn key(base: &str) -> String {
    base.trim().trim_end_matches('/').to_lowercase()
}

fn load_all() -> BTreeMap<String, Progress> {
    let text = fs::read_to_string(state_path()).unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let mut out = BTreeMap::new();
    if let Some(obj) = v.as_object() {
        for (k, val) in obj {
            out.insert(k.clone(), Progress::from_json(val));
        }
    }
    out
}

fn save_all(map: &BTreeMap<String, Progress>) {
    let mut obj = serde_json::Map::new();
    for (k, p) in map {
        obj.insert(k.clone(), p.to_json());
    }
    let p = state_path();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&Value::Object(obj)) {
        if fs::write(&tmp, s).is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

/// 读某个站点的进度。
pub fn progress(base: &str) -> Value {
    let k = key(base);
    let map = load_all();
    match map.get(&k) {
        Some(p) => json!({ "ok": true, "progress": p.to_json() }),
        None => json!({ "ok": true, "progress": Value::Null }),
    }
}

fn put(base: &str, p: Progress) {
    let mut map = load_all();
    map.insert(key(base), p);
    save_all(&map);
}

/// 某个站点当前存的**刷新令牌**指针（读登录流程那边的那份记录）。
///
/// 为什么需要它（2026-12-15 openminds 实测）：刷新令牌是跟访问令牌**同一次登录**
/// 一起从 localStorage 读出来的，只存在这里；而套餐台账（`plans.json`）里的
/// `refresh_ref` 是「登记时抄过去的」，两边不同步。
///
/// 台账那份一旦空了（比如换令牌时没带新的 refresh），令牌过期后就**永远续不上**，
/// 只能让用户重新登录——报出来的是「登录态失效，重新粘一次 token」，用户完全看不懂。
/// 这里提供回落，让「明明有刷新令牌可用」的情况能续上。
pub fn refresh_ref_for(base: &str) -> String {
    load_all()
        .get(&key(base))
        .map(|p| p.refresh_ref.clone())
        .unwrap_or_default()
}

/// 某个站点当前存的**访问令牌**指针（读登录流程那边的那份记录）。
///
/// 同一个道理（2026-12-15 openminds）：台账的 `token_ref` 可能**悬空**
/// （指针在、保管箱里查无此键），而登录流程那份一直存着一把可用的。
pub fn token_ref_for(base: &str) -> String {
    load_all()
        .get(&key(base))
        .map(|p| p.token_ref.clone())
        .unwrap_or_default()
}

/// 续期成功后把新的令牌指针**同步**到登录流程那份记录。
///
/// 为什么必须同步（2026-12-15 openminds 实测）：台账（`plans.json`）和登录流程
/// （`relay-setup.json`）各存一份指针。续期只写台账的话，登录流程那份还指着
/// **旧令牌**——而旧令牌已经被删（`forget_cookie`）→ 那份指针悬空 →
/// 下次过期时回落逻辑找的正是它 → 续期又失败。两边必须指向同一把新的。
pub fn update_token_refs(base: &str, token_ref: &str, refresh_ref: &str) {
    let k = key(base);
    let mut map = load_all();
    if let Some(p) = map.get_mut(&k) {
        if !token_ref.is_empty() {
            p.token_ref = token_ref.to_string();
        }
        if !refresh_ref.is_empty() {
            p.refresh_ref = refresh_ref.to_string();
        }
    } else {
        // 还没有记录就建一条：至少把令牌指针记下来，回落逻辑才有东西可用
        map.insert(
            k.clone(),
            Progress {
                base: base.trim().trim_end_matches('/').to_string(),
                framework: String::new(),
                label: String::new(),
                unit: "usd".into(),
                token_ref: token_ref.to_string(),
                refresh_ref: refresh_ref.to_string(),
                user_id: String::new(),
                step: 4,
                done: false,
                error: String::new(),
                message: "令牌已自动续期".into(),
                amount: None,
                signed: false,
            },
        );
    }
    save_all(&map);
}

/// 推进一个站点的登录流程。**能自动做的都自动做**，需要人操作的那步（登录）
/// 会把窗口打开并把进度停在那里，等她登完再点一次「继续」或等后台轮询推进。
///
/// `plan_id` 给了的话，拿到令牌后顺手写进套餐台账（这样它出现在「订阅套餐」列表里）。
pub fn advance(plan_id: &str, base: &str, manual: bool) -> Value {
    let _serial = ADVANCE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let base = base.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return json!({ "ok": false, "error": "先填站点地址（例：https://your-site.com）" });
    }
    if !base.starts_with("https://") {
        return json!({ "ok": false, "error": "站点地址要用 https://" });
    }
    let mut p = load_all().get(&key(&base)).cloned().unwrap_or_default();
    p.base = base.clone();

    // ── step 1：认框架 ───────────────────────────────────────────
    //
    // ⚠ 认不出的站**不能**沿用旧记录里的 `newapi` 兜底：那条记录是上次探测失败时
    // 写进去的占位框架，它的 `/api/user/checkin` 在那个站根本不存在，再按它去读
    // 只会得到 404（2026-12-14 openminds 就是这么卡死的）。
    // 所以「framework 为空」**或**「还停在兜底占位上」都要重新探测一次。
    let is_fallback = p.framework == "newapi" && p.label == "通用中转站";
    if p.framework.is_empty() || is_fallback {
        let d = crate::relay::detect(&base);
        if d["ok"] == true {
            p.framework = d["framework"].as_str().unwrap_or("").to_string();
            p.label = d["label"].as_str().unwrap_or("").to_string();
            p.unit = d["unit"].as_str().unwrap_or("usd").to_string();
            p.step = 2;
            p.error.clear();
            p.message = format!("已识别站点类型：{}", p.label);
        } else if p.framework.is_empty() {
            // 认不出也不打回：可能是没开签到的站。标成 manual，额度仍可读。
            p.framework = "newapi".to_string();
            p.label = "通用中转站".to_string();
            p.unit = "usd".to_string();
            p.step = 2;
            p.message = "未识别出具体类型，将按通用方式尝试".to_string();
        } else {
            // 兜底记录重探仍失败：保留原样，别把已有进度抹掉
            p.message = "未识别出具体类型，将按通用方式尝试".to_string();
        }
        put(&base, p.clone());
    }

    let fw = match crate::relay::framework(&p.framework) {
        Some(f) => f,
        None => return json!({ "ok": false, "error": format!("框架「{}」不认识", p.framework) }),
    };

    // ── 用户亲手点「登录 / 重新登录」= 必须真的把窗口打开 ──────────────
    //
    // ⚠ 这是 2026-12-20 老师报「登录和刷新额度都没什么反应」的直接原因。
    //
    // 下面 step 2/3 的条件是 `p.token_ref.is_empty()`：令牌**已有**就整段跳过登录，
    // 直接去读额度。于是点「登录」「重新登录」时窗口根本不动一下——
    // 界面上看起来就是"点了没反应"。更糟的是读额度若失败（网络抖动），
    // 用户只会看到一句错误，而那个本该让他重新登录的窗口从未出现，
    // 于是反复点、反复没反应。
    //
    // 规则：`manual=true` 是**明确意图**，令牌在不在都要把该站页面摆出来；
    // `manual=false`（后台轮询）照旧绝不抢窗口，避免三个站互相踢。
    if manual {
        if let Ok(app) = crate::plans_session::handle() {
            let host = crate::plans_session::current_host(app);
            let already_here =
                !host.is_empty() && host == crate::plans_session::domain_of(&base);
            // 没令牌 → 登录页；有令牌 → 该框架登记的站内页（多半是仪表盘/签到页），
            // 让她能自己看一眼到底是登录掉了还是别的问题。
            let target = if p.token_ref.is_empty() {
                format!("{base}/login")
            } else if fw.page.is_empty() {
                format!("{base}/")
            } else {
                format!("{base}{}", fw.page)
            };
            if !already_here {
                if let Err(e) = crate::plans_session::open_login(app, &target) {
                    p.error = e.clone();
                    put(&base, p.clone());
                    return json!({ "ok": false, "error": e, "progress": p.to_json() });
                }
            }
            p.message = if p.token_ref.is_empty() {
                "登录窗口已打开，请在该窗口完成登录，之后将自动继续".to_string()
            } else if already_here {
                "窗口已停在站点页面；如登录已失效，请在窗口里重新登录".to_string()
            } else {
                "已为你打开站点页面；如登录已失效，请在窗口里重新登录".to_string()
            };
            put(&base, p.clone());
        }
    }

    // ── step 2/3：开登录窗 + 等登录完成 ─────────────────────────
    // 令牌已经有了就跳过登录，直接往下走。
    if p.token_ref.is_empty() {
        let app = match crate::plans_session::handle() {
            Ok(h) => h,
            Err(e) => return json!({ "ok": false, "error": e }),
        };
        // 先看看会话窗是不是已经停在这个站、并且已经登好了（用户可能刚登完）
        //
        // ⚠ **三个键一次读回来**（2026-12-15 老师：「点了我已登录之后，反应非常慢」）。
        // 原来连着调三次 `read_local_storage`，每次最坏等 6 秒 → 最坏 18 秒。
        // `read_local_storage_many` 一次 eval 往返就够。
        let bag = crate::plans_session::read_local_storage_many(
            app,
            &base,
            &["auth_token", "refresh_token", "auth_user"],
        )
        .unwrap_or_default();
        let tok = bag.get("auth_token").cloned().unwrap_or_default();
        let refresh = bag.get("refresh_token").cloned().unwrap_or_default();
        if !tok.is_empty() {
            // New API / One API 系签到要 New-Api-User 头（数字用户 ID）。
            // 站点把它存在 localStorage.auth_user 里（JSON，含 id），顺带取出来。
            // 取不到不算错：Sub2API 系根本不需要这个头。
            if p.user_id.is_empty() {
                if let Some(raw) = bag.get("auth_user") {
                    if let Ok(v) = serde_json::from_str::<Value>(raw) {
                        let id = v["id"].as_i64().map(|n| n.to_string())
                            .or_else(|| v["id"].as_str().map(str::to_string))
                            .unwrap_or_default();
                        p.user_id = id;
                    }
                }
            }
            // 保管箱锁着就当场说清楚，别带着空指针往下走
            let token_ref = match store_secret(&base, &tok) {
                Ok(k) => k,
                Err(e) => {
                    p.error = e.clone();
                    put(&base, p.clone());
                    return json!({ "ok": false, "error": e, "progress": p.to_json() });
                }
            };
            p.token_ref = token_ref;
            if !refresh.trim().is_empty() {
                match store_secret(&base, refresh.trim()) {
                    Ok(k) => p.refresh_ref = k,
                    Err(e) => {
                        p.error = e.clone();
                        put(&base, p.clone());
                        return json!({ "ok": false, "error": e, "progress": p.to_json() });
                    }
                }
            }
            p.step = 4;
            p.message = "已从该站点会话中获取访问令牌".to_string();
            put(&base, p.clone());
        } else {
            // 还没登好：需要登录窗口停在登录页。
            //
            // ⚠ **只在窗口不在这个站的时候才导航**：这个函数每 3 秒被轮询调一次，
            // 如果每次都 navigate 到 /login，她正在输的账号密码会被整页刷新冲掉
            //（2026-12-13 差点这么发出去）。窗口已经在该站就什么都不做，
            // 只把「请登录」的状态回报给界面。
            let host = crate::plans_session::current_host(app);
            let already_here = !host.is_empty()
                && host == crate::plans_session::domain_of(&base);
            // ⚠ **只有用户亲手点「登录」才导航**（manual=true）。
            // 后台轮询 manual=false：窗口在谁那儿就等谁，绝不去抢。
            // 三个站同时等待时，若轮询也导航，窗口会在三个站之间来回跳，
            // 每个站都登录不完 —— 用户看到的就是"一直在不同站点刷新，没完没了"。
            if manual && !already_here {
                let target = format!("{base}/login");
                let opened = crate::plans_session::handle()
                    .and_then(|h| crate::plans_session::open_login(h, &target))
                    .map(|_| ());
                if let Err(e) = opened {
                    p.error = e.clone();
                    put(&base, p.clone());
                    return json!({ "ok": false, "error": e, "progress": p.to_json() });
                }
                p.message = "登录窗口已打开，请在该窗口完成登录，之后将自动继续".to_string();
            } else if already_here {
                p.message = "请在该站点的登录窗口完成登录".to_string();
            } else {
                // 轮询撞上"窗口不在这个站"：安静等待，不导航、不报错。
                p.step = 2;
                put(&base, p.clone());
                return json!({
                    "ok": true, "need_login": true, "progress": p.to_json(),
                    "msg": "等待在该站点登录",
                });
            }
            p.step = 2;
            put(&base, p.clone());
            return json!({
                "ok": true, "need_login": true, "progress": p.to_json(),
                "msg": p.message,
            });
        }
    } else if p.refresh_ref.is_empty() {
        // ── 补读刷新令牌 ────────────────────────────────────────────
        //
        // ⚠ **有访问令牌但没有刷新令牌 = 埋雷**（2026-12-15 openminds 实测）。
        //
        // 访问令牌会过期（openminds 报 `Token has expired`）。过期后要靠
        // refresh_token 换一把新的 —— 台账里没有 refresh_ref 就**永远续不上**，
        // 只能让用户重新登录。而台账的 refresh_ref 为什么会空？
        //   `save_relay_setup` 里：换了新令牌却没带新 refresh → 把旧的清空；
        //   而 refresh 是跟令牌**同一次登录**一起读出来的，
        //   令牌已有时（`p.token_ref` 非空）这段代码根本不走 → refresh 压根没读过。
        // 结果：令牌过期 → 401 → 「登录态失效，重新粘一次 token」→ 用户一脸懵。
        //
        // 这里补上：会话窗正好停在这个站的话，把 refresh_token 读出来存进保管箱。
        // 读不到不算错（有些站没有刷新令牌），跳过即可。
        if let Ok(app) = crate::plans_session::handle() {
            let host = crate::plans_session::current_host(app);
            if !host.is_empty() && host == crate::plans_session::domain_of(&base) {
                if let Ok(refresh) =
                    crate::plans_session::read_local_storage(app, &base, "refresh_token")
                {
                    if !refresh.trim().is_empty() {
                        if let Ok(k) = store_secret(&base, refresh.trim()) {
                            p.refresh_ref = k;
                            put(&base, p.clone());
                        }
                    }
                }
            }
        }
    }

    // ── step 4：写进套餐台账（如果给了 plan_id） ────────────────────
    if !plan_id.is_empty() {
        if let Err(e) = attach_to_plan(plan_id, &base, &p, &p.user_id) {
            p.error = e.clone();
            put(&base, p.clone());
            return json!({ "ok": false, "error": e, "progress": p.to_json() });
        }
    }
    // ── step 5：读额度 ────────────────────────────────────────────
    //
    // 顺序按「代价从低到高」：台账令牌 → localStorage → refresh → 重新登录。
    // 原来的写法只有「台账令牌 → refresh」，refresh 一失败就 return，
    // 于是"令牌失效"变成了死锁：点多少次都还是同一句报错，登录窗再也不弹
    //（2026-12-14 用户三个站全卡在这里，她的原话是「他不弹登录窗口我怎么登录」）。
    //
    // ⚠ 保管箱锁着时 secrets::get 返回 None，不能让下面把它误判成「令牌失效」
    // 去清掉台账指针——那会把一份有效令牌白清掉。
    if !crate::secrets::available() {
        let e = "保管箱已锁定：先在驾驶舱里解锁保管箱，再继续".to_string();
        p.error = e.clone();
        put(&base, p.clone());
        return json!({ "ok": false, "error": e, "progress": p.to_json() });
    }
    let month = chrono::Local::now().format("%Y-%m").to_string();
    let mut st = {
        let token = crate::secrets::get(&p.token_ref).unwrap_or_default();
        crate::relay::status(fw, &base, &token, &p.user_id, &month)
    };

    // ② 台账令牌不管用：先看看她是不是刚在这个站登录过（localStorage 里有新鲜的）
    if st["ok"] == false && is_auth_failure(&st) {
        if let Ok(app) = crate::plans_session::handle() {
            if let Ok(fresh) = crate::plans_session::read_local_storage(app, &base, "auth_token") {
                match store_secret(&base, &fresh) {
                    Ok(k) => {
                        p.token_ref = k;
                        let refresh = crate::plans_session::read_local_storage(
                            app, &base, "refresh_token",
                        )
                        .unwrap_or_default();
                        if !refresh.trim().is_empty() {
                            if let Ok(kr) = store_secret(&base, refresh.trim()) {
                                p.refresh_ref = kr;
                            }
                        }
                        if p.user_id.is_empty() {
                            if let Ok(raw) =
                                crate::plans_session::read_local_storage(app, &base, "auth_user")
                            {
                                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                                    p.user_id = v["id"]
                                        .as_i64()
                                        .map(|n| n.to_string())
                                        .or_else(|| v["id"].as_str().map(str::to_string))
                                        .unwrap_or_default();
                                }
                            }
                        }
                        put(&base, p.clone());
                        let token = crate::secrets::get(&p.token_ref).unwrap_or_default();
                        st = crate::relay::status(fw, &base, &token, &p.user_id, &month);
                    }
                    Err(_) => {}
                }
            }
        }
    }

    // ③ 还是不行：用刷新令牌换一把新的
    if st["ok"] == false && is_auth_failure(&st) && !p.refresh_ref.is_empty() {
        let refresh = crate::secrets::get(&p.refresh_ref).unwrap_or_default();
        if let Ok((new_token, new_refresh)) = crate::relay::refresh_token(fw, &base, &refresh) {
            if let Ok(k) = store_secret(&base, &new_token) {
                p.token_ref = k;
                if !new_refresh.trim().is_empty() {
                    if let Ok(kr) = store_secret(&base, new_refresh.trim()) {
                        p.refresh_ref = kr;
                    }
                }
                put(&base, p.clone());
                let token = crate::secrets::get(&p.token_ref).unwrap_or_default();
                st = crate::relay::status(fw, &base, &token, &p.user_id, &month);
            }
        }
    }

    // ④ 三条路都不通 → 清掉失效令牌，回到「需要登录」，并当场把登录窗打开。
    //    这是这次返工的关键：**失效不是终点，是回到登录的开关**。
    if st["ok"] == false && is_auth_failure(&st) {
        // 清令牌之前先确认「是不是真的登录态失效」。
        // 2026-12-22 老师已登录却一直「等待重新登录该站点」：签到接口回 HTTP 403，
        // 但同一把令牌打 /api/v1/auth/me 是 200（余额也读得到）。这时清令牌 = 误判：
        // 她明明登着，卡片却一直等重登，轮询每 4 秒又把刚读到的新令牌再清一次。
        // 和 fetch_relay 同一条口径：余额能读 = 登录有效；签到读不到只当附注，不动令牌。
        let bal = if p.token_ref.is_empty() {
            None
        } else {
            let token = crate::secrets::get(&p.token_ref).unwrap_or_default();
            if token.trim().is_empty() {
                None
            } else {
                crate::relay::account_balance(&base, &token)
            }
        };
        if let Some((amount, _from)) = bal {
            p.error.clear();
            p.step = 5;
            p.done = true;
            p.message = format!(
                "登录态有效，但签到状态暂时读不到（{}）；余额可读：${:.2}",
                st["error"].as_str().unwrap_or("未知原因"),
                amount
            );
            put(&base, p.clone());
            if !plan_id.is_empty() {
                let _ = crate::plans::fetch(plan_id);
            }
            return json!({
                "ok": true, "progress": p.to_json(),
                "balance": json!({ "amount": amount }),
                "msg": p.message,
            });
        }
        // 台账里那份也要清，否则套餐卡还显示「已登录」，刷新额度继续报错
        if !plan_id.is_empty() {
            let _ = crate::plans::clear_relay_token(plan_id);
        }
        p.token_ref.clear();
        p.refresh_ref.clear();
        p.user_id.clear();
        p.step = 2;
        p.error.clear();
        put(&base, p.clone());

        if let Ok(app) = crate::plans_session::handle() {
            let host = crate::plans_session::current_host(app);
            let already_here =
                !host.is_empty() && host == crate::plans_session::domain_of(&base);
            if manual {
                if !already_here {
                    let _ = crate::plans_session::open_login(app, &format!("{base}/login"));
                }
                p.message = if already_here {
                    "登录状态已失效，请在该站点的登录窗口重新登录".to_string()
                } else {
                    "登录状态已失效，已为你打开登录页；登录后将自动继续".to_string()
                };
            } else {
                // 轮询撞上失效：只清令牌、安静等，不抢窗口
                p.message = "等待重新登录该站点".to_string();
            }
        } else {
            p.message = "登录状态已失效，请重新登录".to_string();
        }
        put(&base, p.clone());
        return json!({
            "ok": true, "need_login": true, "progress": p.to_json(),
            "msg": p.message,
        });
    }

    // 非鉴权类失败（连不上、不是 JSON、接口不存在之类）：如实报，别把网络问题说成令牌问题。
    //
    // 但**签到读不到 ≠ 这个站没用了**：余额是另一条路（`account_balance` 读
    // `/api/v1/auth/me`）。以前这里直接整条判失败，卡片就一直显示「— usd」，
    // 用户看到的只有一句「HTTP 404：」，既不知道签到在哪、也看不到余额。
    // 所以这里顺手把余额读出来带上：签到失败照实说，余额能读就给她余额。
    if st["ok"] == false {
        p.error = st["error"].as_str().unwrap_or("读不到额度").to_string();
        let token = crate::secrets::get(&p.token_ref).unwrap_or_default();
        let bal = if token.trim().is_empty() {
            None
        } else {
            crate::relay::account_balance(&base, &token)
        };
        p.message = match &bal {
            Some((amount, _)) => format!(
                "签到状态读不到（{}）；余额仍可读到：${amount:.2}",
                p.error
            ),
            None => format!("签到状态读不到：{}", p.error),
        };
        // 余额读到了：登录本身是成功的，按「至少有一边可读」算成功，
        // 顺手把余额落进套餐台账（否则卡片上仍然没有数）。
        if bal.is_some() {
            p.error.clear();
            p.step = 5;
            put(&base, p.clone());
            if !plan_id.is_empty() {
                let _ = crate::plans::fetch(plan_id);
            }
            return json!({
                "ok": true, "progress": p.to_json(),
                "balance": bal.as_ref().map(|(a, from)| json!({ "amount": a, "from": from })),
                "msg": p.message,
            });
        }
        put(&base, p.clone());
        return json!({
            "ok": false, "error": p.error.clone(), "progress": p.to_json(),
            "balance": Value::Null,
            "msg": p.message,
        });
    }

    // 站方暂停签到（OmniAi 2026-12-24 实测 enabled=false、页面写「签到暂时关闭」）：
    // 这不是「今天还没签」——文案照站内说法写「签到暂时关闭」，下面也不走自动领取。
    let paused = st["enabled"].as_bool() == Some(false);
    p.signed = st["signed_today"].as_bool().unwrap_or(false);
    p.amount = st["amount"].as_f64();
    p.step = 5;
    p.message = format!(
        "读到了：{}",
        if p.signed { "今天已签" } else if paused { "签到暂时关闭（站方已暂停）" } else { "今天还没签" }
    );

    // ── step 6：今天还没签就领一次 ────────────────────────────────
    // paused 时 claimable 已经为 false，这里再挡一道：以后谁改了 claimable 的算法，
    // 也不能在站方关闭签到时把 POST 发出去。
    if !p.signed && !paused && st["claimable"].as_bool().unwrap_or(false) {
        let token = crate::secrets::get(&p.token_ref).unwrap_or_default();
        let c = crate::relay::claim(fw, &base, &token, &p.user_id);
        if c["ok"] == true {
            p.signed = true;
            p.amount = c["amount"].as_f64().or(p.amount);
            p.message = format!("签到成功{}", p.amount.map(|a| format!("（+{a}）")).unwrap_or_default());
        } else {
            p.message = format!("签到失败：{}", c["error"].as_str().unwrap_or("原因未知"));
        }
    } else if p.signed {
        p.message = "今日已签到".to_string();
    }

    p.step = 6;
    p.done = true;
    p.error = String::new();
    put(&base, p.clone());
    // 把读到的额度落到套餐卡上（packs + last_ok），不然卡片还是「— usd」
    if !plan_id.is_empty() {
        let _ = crate::plans::fetch(plan_id);
    }
    json!({ "ok": true, "progress": p.to_json(), "status": st, "msg": p.message })
}


/// 这次失败是不是「令牌不管用」这一类。
/// 只有这一类才值得去换 localStorage / refresh / 重新登录；
/// 网络不通、返回不是 JSON 这些**不能**被说成「令牌失效」，
/// 否则用户按提示重登一次还是连不上，真问题被埋掉。
fn is_auth_failure(st: &Value) -> bool {
    let e = st["error"].as_str().unwrap_or("");
    // Cloudflare 边缘偶尔甩到区域受限节点回 403 region_unavailable（不是令牌问题，
    // 实测同一令牌换条连接就 200）。绝不能认成鉴权失败去清令牌/踢重登。
    if e.contains("region_unavailable") {
        return false;
    }
    e.contains("401")
        || e.contains("403")
        || e.contains("登录")
        || e.contains("令牌")
        || e.contains("Authorization")
        || e.contains("UNAUTHORIZED")
        || e.contains("INVALID_TOKEN")
        || e.contains("token_invalid")
}

/// 存一份密文到保管箱，返回指针键。
///
/// **失败必须报错，不能返回空串**：原来返回空串，调用方把 `token_ref=""` 当成功
/// 继续往下跑，最后在「读额度」那步报「还没填访问令牌」——完全误导
/// （2026-12-13 截图里的「同步失败：还没填访问令牌」就是这么来的）。
fn store_secret(base: &str, value: &str) -> Result<String, String> {
    // ⚠ 假令牌不许进保管箱（2026-12-14 openminds 存进了字符串 "null"）。
    //
    // `localStorage.getItem` 取不到时返回 JS null，经 JSON.stringify + eval 双层编码
    // 会变成四个字母的字符串 "null"。存进去之后：登录那步显示"成功"，
    // 但每次请求 401 → 被当成令牌失效去重登 → 又存一次 "null"，死循环。
    // 这一层是兜底：不管上游哪条路来的值，这里都拦一次。
    // 先于保管箱检查：值本身是空的/假的不需要问保管箱，也让这条规则能单测。
    let v = value.trim();
    if v.is_empty() || v == "null" || v == "undefined" {
        return Err(format!(
            "站点 {base} 还没登录成功（读到的是空值/{v}）——请在登录窗口里完成登录后再点继续"
        ));
    }
    if !crate::secrets::available() {
        return Err("保管箱已锁定：先在驾驶舱里解锁保管箱，再登录中转站".into());
    }
    let key = format!("relay-setup:{}:{}", crate::remote::random_hex(8).unwrap_or_default(), key(base));
    if !crate::secrets::put(&key, value) {
        return Err("保管箱写入失败：先解锁保管箱再试".into());
    }
    if let Err(e) = crate::secrets::flush() {
        crate::secrets::remove(&key);
        return Err(format!("保管箱保存失败：{e}"));
    }
    Ok(key)
}

/// 把已登录的中转站写入套餐台账。
fn attach_to_plan(plan_id: &str, base: &str, p: &Progress, user_id: &str) -> Result<(), String> {
    let (ok, msg, id) = crate::plans::save_relay_setup(
        plan_id,
        base,
        &p.framework,
        &p.token_ref,
        &p.refresh_ref,
        user_id,
    );
    if !ok {
        return Err(msg);
    }
    let _ = id;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **台账的 refresh_ref 空了，要能回落到登录流程存的那份**（2026-12-15 openminds）。
    ///
    /// 实测事故：openminds 台账 refresh_ref=None（换令牌时被 `save_relay_setup` 清空），
    /// 而登录流程那边一直存着 → 访问令牌一过期（`Token has expired`）就**续不上**，
    /// 只能让用户重新登录，报的还是「登录态失效，重新粘一次 token」这种看不懂的话。
    #[test]
    fn refresh_ref_falls_back_to_setup_record() {
        // 构造：登录流程那边有 refresh_ref
        let p = Progress {
            base: "https://fallback-test.example".into(),
            framework: "claim-page".into(),
            label: "自建领取页（/claim/）".into(),
            unit: "usd".into(),
            token_ref: "relay-setup:tok".into(),
            refresh_ref: "relay-setup:refresh-from-setup".into(),
            user_id: String::new(),
            step: 4,
            done: false,
            error: String::new(),
            message: String::new(),
            amount: None,
            signed: false,
        };
        let base = "https://fallback-test.example";
        put(base, p);
        // 这个站点的 refresh_ref 能从登录流程那份里取到
        assert_eq!(
            refresh_ref_for(base),
            "relay-setup:refresh-from-setup",
            "台账没写 refresh_ref 时应能回落到登录流程存的那份"
        );
        // 别的站不该串味
        assert_eq!(
            refresh_ref_for("https://never-registered.example"),
            "",
            "没登记过的站点必须返回空串"
        );
        // 清理：别把测试数据留在真实台账里
        let mut map = load_all();
        map.remove(&key(base));
        save_all(&map);
    }

    #[test]
    fn progress_round_trips_through_json() {
        let p = Progress {
            base: "https://x.com".into(),
            framework: "sub2api-user".into(),
            label: "Sub2API · 用户路由签到".into(),
            unit: "usd".into(),
            token_ref: "relay-setup:abc".into(),
            refresh_ref: "relay-setup:def".into(),
            user_id: "42".into(),
            step: 4,
            done: false,
            error: "".into(),
            message: "已取到令牌".into(),
            amount: Some(12.5),
            signed: false,
        };
        let v = p.to_json();
        let back = Progress::from_json(&v);
        assert_eq!(back.base, p.base);
        assert_eq!(back.framework, p.framework);
        assert_eq!(back.step, 4);
        assert_eq!(back.amount, Some(12.5));
        assert_eq!(back.token_ref, p.token_ref);
        assert_eq!(back.user_id, "42");
    }

    /// 令牌失效 vs 别的失败，必须分清。
    ///
    /// 这个分类决定「要不要清掉令牌、弹登录窗」。认错方向的两个后果都很糟：
    ///   - 把网络错误当令牌失效 → 清掉一把好令牌，逼用户白重登一次；
    ///   - 把令牌失效当普通错误 → 死锁，点多少次都还是同一句报错
    ///     （2026-12-14 用户三个站卡死就是这么来的）。
    #[test]
    fn auth_failure_recognizes_only_token_problems() {
        for e in [
            "HTTP 401：登录已过期，请重新登录",
            "HTTP 403",
            "登录态失效（token 过期或没填）",
            "Authorization header is required",
            "刷新令牌已失效：invalid refresh token",
            "{\"code\":\"UNAUTHORIZED\"}",
        ] {
            assert!(is_auth_failure(&json!({ "ok": false, "error": e })), "应认成令牌问题：{e}");
        }
        for e in [
            "连不上：连接超时",
            "HTTP 500：服务器内部错误",
            "响应不是 JSON：<html>",
            "接口里没找到资源包列表",
            "HTTP 403 region_unavailable（边缘节点区域受限，可稍后重试）：Our services are currently unavailable in your region.",
        ] {
            assert!(!is_auth_failure(&json!({ "ok": false, "error": e })), "不该认成令牌问题：{e}");
        }
        // 成功时不可能是令牌问题
        assert!(!is_auth_failure(&json!({ "ok": true })));
    }

    #[test]
    fn key_normalizes_trailing_slash_and_case() {
        assert_eq!(key("https://X.com/"), key("https://x.com"));
        assert_eq!(key("https://x.com"), "https://x.com");
    }

    /// 假令牌在碰保管箱之前就拦住（"null"/"undefined"/空串）：
    /// 不依赖保管箱是否解锁，单测可直接跑。
    #[test]
    fn store_secret_rejects_fake_token_before_vault() {
        for bad in ["", "   ", "null", " undefined "] {
            let e = store_secret("https://x.com", bad).unwrap_err();
            assert!(e.contains("还没登录成功"), "bad={bad:?} → {e}");
        }
    }
}
