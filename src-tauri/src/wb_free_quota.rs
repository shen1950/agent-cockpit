// WorkBuddy 限免模型「今日已省 / 窗口剩余估算」本地只读统计命令。
// 只读会话 JSONL、workbuddy.db 的 user_id 归属与 local_storage 促销配置；
// 不发任何厂商网络请求、不消耗模型积分。带 15s 缓存与运行串行锁，供卡片前端轮询。
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const SCRIPT: &str = include_str!("../scripts/wb-free-quota.py");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CACHE_TTL: Duration = Duration::from_secs(15);

struct CacheSlot {
    at: Instant,
    value: Value,
}

static CACHE: OnceLock<Mutex<Option<CacheSlot>>> = OnceLock::new();
static RUN_LOCK: Mutex<()> = Mutex::new(());

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn runtime_dir() -> PathBuf {
    crate::registry::base_dir().join("wb-free-quota")
}

fn script_file() -> Result<PathBuf, String> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建限免统计目录失败：{e}"))?;
    let path = dir.join(format!("collector-{:016x}.py", fnv1a(SCRIPT.as_bytes())));
    let need_write = match fs::read(&path) {
        Ok(bytes) => bytes != SCRIPT.as_bytes(),
        Err(_) => true,
    };
    if need_write {
        let tmp = dir.join(format!("collector-{}-{}.tmp", std::process::id(), fnv1a(SCRIPT.as_bytes())));
        fs::write(&tmp, SCRIPT.as_bytes()).map_err(|e| format!("写入限免采集脚本失败：{e}"))?;
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path).map_err(|e| format!("落盘限免采集脚本失败：{e}"))?;
    }
    Ok(path)
}

fn cache() -> &'static Mutex<Option<CacheSlot>> {
    CACHE.get_or_init(|| Mutex::new(None))
}

fn cache_get_fresh(ttl: Duration) -> Option<Value> {
    let g = cache().lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().and_then(|c| if c.at.elapsed() < ttl { Some(c.value.clone()) } else { None })
}

fn cache_get_stale() -> Option<Value> {
    let g = cache().lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().map(|c| c.value.clone())
}

fn cache_put(value: Value) {
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    *g = Some(CacheSlot { at: Instant::now(), value });
}

fn execute_python() -> Result<Value, String> {
    let py = if let Ok(p) = std::env::var("AGENTCOCKPIT_TEST_PYTHON") {
        PathBuf::from(p)
    } else {
        crate::usage::bundled_python().map_err(|e| format!("内置 Python 不可用：{e}"))?
    };
    let script = script_file()?;
    let db = runtime_dir().join("ledger.db");
    let mut cmd = Command::new(py);
    cmd.args(["-I", "-B", "-u", "-X", "utf8"])
        .arg(&script)
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("限免统计子进程启动失败：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("未知错误");
        return Err(format!("限免统计脚本失败：{}", last.chars().take(180).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let s = text.trim();
    let start = s.find('{').ok_or("限免统计未返回 JSON")?;
    serde_json::from_str::<Value>(&s[start..]).map_err(|e| format!("限免统计 JSON 解析失败：{e}"))
}

fn run_with_cache(force: bool) -> Result<Value, String> {
    if !force {
        if let Some(v) = cache_get_fresh(CACHE_TTL) {
            return Ok(v);
        }
    }
    let _serial = RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !force {
        if let Some(v) = cache_get_fresh(Duration::from_secs(5)) {
            return Ok(v);
        }
    }
    match execute_python() {
        Ok(v) => {
            cache_put(v.clone());
            Ok(v)
        }
        Err(e) => {
            if let Some(mut old) = cache_get_stale() {
                if let Some(obj) = old.as_object_mut() {
                    obj.insert("stale".into(), Value::Bool(true));
                    obj.insert("error".into(), Value::String(e));
                }
                Ok(old)
            } else {
                Err(e)
            }
        }
    }
}

#[tauri::command]
pub async fn wb_free_quota_snapshot(force: Option<bool>) -> Result<Value, String> {
    let force = force.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || run_with_cache(force))
        .await
        .map_err(|e| format!("限免统计线程异常：{e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn fnv1a_is_deterministic() {
        assert_eq!(fnv1a(b"workbuddy"), fnv1a(b"workbuddy"));
        assert_ne!(fnv1a(b"a"), fnv1a(b"b"));
    }

    #[test]
    fn embedded_script_isolates_accounts_by_user_id() {
        let py = std::env::var("AGENTCOCKPIT_TEST_PYTHON").map(PathBuf::from)
            .unwrap_or_else(|_| crate::usage::bundled_python().expect("bundled python"));
        let script_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts").join("wb-free-quota.py");
        let tmp = std::env::temp_dir().join(format!("wbf-q-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let home_ai = tmp.join("wb-ai");
        let home_cn = tmp.join("wb-cn");
        fs::create_dir_all(home_ai.join("local_storage")).unwrap();
        fs::create_dir_all(home_ai.join("projects").join("p")).unwrap();
        fs::create_dir_all(home_cn.join("local_storage")).unwrap();

        // 用 Python sqlite3 建一个最小 workbuddy.db，两个账号 u-A / u-B 各一场会话
        let db_py = home_ai.join("mk.py");
        let mut f = fs::File::create(&db_py).unwrap();
        f.write_all(b"import sqlite3,sys\nc=sqlite3.connect(sys.argv[1])\nc.execute('create table sessions (id text primary key, user_id text, title text, custom_title text)')\nc.executemany('insert into sessions values (?,?,?,?)', [('sA','u-A','titleA',None),('sB','u-B','titleB',None)])\nc.commit()\n").unwrap();
        let st = Command::new(&py).arg("-I").arg("-B").arg(&db_py).arg(home_ai.join("workbuddy.db")).status().unwrap();
        assert!(st.success());

        fs::write(home_ai.join("local_storage/wb_entry_a07dfdfabc3c310f15bf1144c592c5d1.info"),
            r#"[{"key":"u-A|personal||||https://www.workbuddy.ai"}]"#).unwrap();
        let now_s = chrono::Utc::now().timestamp();
        let tomorrow_reset = now_s + 3600;
        let cfg = serde_json::json!([{
            "userId": "u-A",
            "data": {
                "models": [
                    {"id": "kimi-k3.2-flash", "name": "Kimi-K3.2-Flash", "credits": "x0.00"},
                    {"id": "kimi-k3.2-flash-paid", "name": "Kimi-K3.2-Flash", "credits": "x0.10"}
                ],
                "modelPromotions": [{
                    "id": "p1", "kind": "discount", "enabled": true,
                    "badge": {"label": "限时免费"}, "discount": {"factor": 0},
                    "modelIds": ["kimi-k3.2-flash"],
                    "schedule": {"validFrom": "2020-01-01T00:00:00+08:00", "validUntil": "2099-01-01T00:00:00+08:00"}
                }]
            }
        }]);
        fs::write(home_ai.join("local_storage/wb_entry_d43e96994f944cfb77961c2ea7d04605.info"),
            serde_json::to_string(&cfg).unwrap()).unwrap();

        let ts_base = now_s * 1000 - 60_000;
        let mk_line = |id: &str, sid: &str, ocr: f64, turn: &str| serde_json::json!({
            "id": id, "type": "function_call", "timestamp": ts_base, "sessionId": sid,
            "providerData": {
                "conversationRequestId": turn, "requestModelId": "kimi-k3.2-flash",
                "requestModelName": "Kimi-K3.2-Flash", "model": "kimi-k3.2-flash",
                "rawUsage": {"prompt_tokens": 100, "completion_tokens": 10, "credit": 0, "original_credit": ocr,
                    "quota": {"model": "kimi-k3.2-flash", "percent": 10, "reset_at": tomorrow_reset.to_string()}}
            }
        }).to_string();
        let jl = format!("{}\n{}\n{}\n",
            mk_line("e1", "sA", 10.5, "tA1"),
            mk_line("e2", "sA", 11.47, "tA2"),
            mk_line("e3", "sB", 3.25, "tB1"));
        fs::write(home_ai.join("projects/p/sess.jsonl"), jl).unwrap();

        let run_script = || {
            let mut cmd = Command::new(&py);
            cmd.args(["-I", "-B", "-u", "-X", "utf8"])
                .arg(&script_path)
                .arg("--db").arg(tmp.join("ledger.db"))
                .arg("--home-ai").arg(&home_ai)
                .arg("--home-cn").arg(&home_cn)
                .arg("--now-ms").arg((now_s * 1000).to_string());
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "python stderr: {}", String::from_utf8_lossy(&out.stderr));
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };

        let v1 = run_script();
        let by_uid = &v1["apps"]["workbuddy-intl"]["by_uid"];
        assert!((by_uid["u-A"]["today_orig"].as_f64().unwrap() - 21.97).abs() < 0.001);
        assert!((by_uid["u-B"]["today_orig"].as_f64().unwrap() - 3.25).abs() < 0.001);
        assert_eq!(by_uid["u-A"]["today_turns"].as_i64().unwrap(), 2);
        // 增量第二次运行结果一致
        let v2 = run_script();
        assert!((v2["apps"]["workbuddy-intl"]["by_uid"]["u-A"]["today_orig"].as_f64().unwrap() - 21.97).abs() < 0.001);

        let _ = fs::remove_dir_all(&tmp);
    }
}
