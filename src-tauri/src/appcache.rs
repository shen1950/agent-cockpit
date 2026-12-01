//! 程序清单的短时缓存。
//!
//! `all_apps_raw()` 要把内置清单、手工添加、自动发现三份合并，并为**每一条**
//! 探测真实可执行文件路径（glob 扫目录 + 读 `.qoder-versions`）。
//! 而 `app_def()` / `profile_dir()` / `shares_one_profile()` 都会各自调它一次——
//! `build_state` 里 21 个程序各调两遍，就是几百次文件系统探测，
//! 每 4 秒一轮的轮询把它变成常驻 CPU 开销（实测每轮 2~5 秒）。
//!
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Apps = Vec<crate::registry::AppDef>;
static CACHE: OnceLock<Mutex<Option<(Instant, Apps)>>> = OnceLock::new();

pub fn all_apps_raw() -> Apps {
    let mut cached = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, apps)) = cached.as_ref() {
        if at.elapsed() < Duration::from_secs(3) { return apps.clone(); }
    }
    let apps = crate::registry::all_apps_raw_uncached();
    *cached = Some((Instant::now(), apps.clone()));
    apps
}

pub fn invalidate() {
    if let Some(cache) = CACHE.get() {
        *cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
