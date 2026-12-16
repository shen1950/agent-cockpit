//! 安装变化只触发原有扫描入口。连续两次看到同一变化才提交，避免安装中途写入。
use std::{
    collections::BTreeSet,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::Duration,
};
use winreg::{
    enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    RegKey,
};

fn stamp(dir: &Path, depth: usize, output: &mut BTreeSet<(PathBuf, u64)>, budget: &mut usize) {
    if *budget == 0 || !crate::software_probe::local(dir) || crate::software_probe::is_link(dir) {
        return;
    }
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(meta) = entry.metadata() else { continue };
        let path = entry.path();
        if meta.is_dir() && depth > 0 {
            stamp(&path, depth - 1, output, budget);
        } else if meta.is_file()
            && path.extension().is_some_and(|ext| {
                ["exe", "lnk", "cmd", "bat"]
                    .iter()
                    .any(|s| ext.eq_ignore_ascii_case(s))
            })
        {
            let changed = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or_default();
            output.insert((path, changed));
        }
    }
}

static SCANNED: std::sync::Mutex<Option<u64>> = std::sync::Mutex::new(None);
pub(crate) fn completed(value: u64) {
    *SCANNED.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
}

pub(crate) fn fingerprint() -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let uninstall = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    for (hive, path) in [
        (HKEY_CURRENT_USER, uninstall),
        (HKEY_LOCAL_MACHINE, uninstall),
        (
            HKEY_LOCAL_MACHINE,
            r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
    ] {
        if let Ok(k) = RegKey::predef(hive).open_subkey(path) {
            k.enum_keys()
                .flatten()
                .take(4096)
                .collect::<BTreeSet<_>>()
                .hash(&mut hash);
        }
    }
    let mut files = BTreeSet::new();
    if let Some(desktop) = crate::software_probe::desktop() {
        stamp(&desktop, 0, &mut files, &mut 4096);
    }
    for (var, sub, depth) in [
        ("APPDATA", "Microsoft/Windows/Start Menu/Programs", 4),
        ("ProgramData", "Microsoft/Windows/Start Menu/Programs", 4),
        ("PUBLIC", "Desktop", 0),
        ("APPDATA", "npm", 0),
        ("LOCALAPPDATA", "Microsoft/WindowsApps", 0),
        ("LOCALAPPDATA", "Programs", 1),
    ] {
        if let Some(root) = std::env::var_os(var) {
            stamp(&PathBuf::from(root).join(sub), depth, &mut files, &mut 4096);
        }
    }
    let mut budget = 4096;
    let roots = crate::discover::ai_install_roots();
    roots.hash(&mut hash);
    for root in roots {
        stamp(&root, 1, &mut files, &mut budget);
    }
    if let Ok(env) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Environment") {
        if let Ok(user_path) = env.get_value::<String, _>("Path") {
            user_path.hash(&mut hash);
            for dir in std::env::split_paths(&user_path).take(64) {
                if dir.to_string_lossy().starts_with(r"\\") {
                    continue;
                }
                stamp(&dir, 0, &mut files, &mut budget);
            }
        }
    }
    files.hash(&mut hash);
    hash.finish()
}

#[derive(Default)]
struct Watch {
    saved: Option<u64>,
    pending: Option<u64>,
}
impl Watch {
    fn poll(&mut self, value: u64) -> bool {
        if self.saved == Some(value) {
            self.pending = None;
            return false;
        }
        let stable = self.saved.is_none() || self.pending == Some(value);
        self.pending = Some(value);
        stable
    }
    fn accept(&mut self) {
        self.saved = self.pending.take();
    }
}

pub(crate) fn run() {
    let mut watch = Watch::default();
    loop {
        let mut wait = 45;
        if !crate::settings::get()["general"]["auto_scan"]
            .as_bool()
            .unwrap_or(true)
        {
            watch = Watch::default();
            SCANNED.lock().unwrap_or_else(|e| e.into_inner()).take();
        } else {
            let now = fingerprint();
            if let Some(manual) = SCANNED.lock().unwrap_or_else(|e| e.into_inner()).take() {
                watch.saved = Some(manual);
                watch.pending = None;
            }
            if watch.poll(now) {
                let result = crate::commands::do_rescan();
                if result["ok"] == true {
                    watch.accept();
                } else {
                    wait = 180;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(wait));
    }
}

#[test]
fn first_scan_then_only_settled_changes_and_failed_runs_retry() {
    let mut w = Watch::default();
    assert!(w.poll(1));
    w.accept();
    assert!(!w.poll(1));
    assert!(!w.poll(2));
    assert!(!w.poll(1));
    assert!(!w.poll(2));
    assert!(!w.poll(3));
    assert!(w.poll(3));
    assert!(w.poll(3));
    w.accept();
    assert!(!w.poll(3));
}

#[test]
fn install_fingerprint_only_tracks_launch_entries() {
    let d = tempfile::tempdir().unwrap();
    let read = || {
        let mut items = BTreeSet::new();
        stamp(d.path(), 1, &mut items, &mut 24);
        items
    };
    fs::write(d.path().join("unrelated.txt"), b"x").unwrap();
    assert!(read().is_empty());
    let child = d.path().join("New");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("New.exe"), b"x").unwrap();
    assert_eq!(read().len(), 1);
}
