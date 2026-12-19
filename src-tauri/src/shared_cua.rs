//! Same cache key as the Windows desktop launcher. No account data belongs here.
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    time::{Duration, Instant},
};

const FILES: [&str; 3] = ["manifest.json", "bin/node.exe", "bin/node_repl.exe"];

fn fingerprint(dir: &Path) -> io::Result<String> {
    if !fs::metadata(dir.join("bin/node_modules"))?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "缺少 bin/node_modules",
        ));
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut combined = Sha256::new();
    for name in FILES {
        let mut file = File::open(dir.join(name))?;
        let mut digest = Sha256::new();
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        combined.update(name.as_bytes());
        combined.update([0]);
        combined.update(format!("{:x}", digest.finalize()));
        combined.update([0]);
    }
    Ok(format!("{:x}", combined.finalize()))
}

pub(super) fn installed(root: &Path, source: &Path) -> Option<String> {
    let expected = fingerprint(source).ok()?;
    let key = &expected[..16];
    (fingerprint(&root.join(key)).ok()? == expected).then(|| key.to_owned())
}

// Windows releases the file lock even if the launcher crashes. Never remove
// another process's staging directory or lock file.
fn lock(root: &Path) -> io::Result<File> {
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".agentcockpit.lock"))?;
    let start = Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(fs::TryLockError::Error(e)) => return Err(e),
            Err(fs::TryLockError::WouldBlock) => {
                if start.elapsed() > Duration::from_secs(240) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "等待其他实例准备运行环境超时",
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

pub(super) fn ensure(root: &Path, source: &Path) -> io::Result<(String, bool)> {
    fs::create_dir_all(root)?;
    let _guard = lock(root)?;
    let expected = fingerprint(source)?;
    let key = expected[..16].to_owned();
    let dest = root.join(&key);
    let ready = || match fingerprint(&dest) {
        Ok(v) => Ok(v == expected),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    if ready()? {
        return Ok((key, false));
    }

    let stage = tempfile::Builder::new()
        .prefix(".staging-ac-")
        .tempdir_in(root)?;
    super::copy_plain(source, stage.path())?;
    if fingerprint(stage.path())? != expected {
        return Err(io::Error::other("复制期间组件发生变化，请在更新完成后重试"));
    }

    // A desktop launched outside AgentCockpit may have finished in parallel.
    // Preserve a damaged directory and only replace it after verifying the copy.
    let mut backup = None;
    if dest.try_exists()? {
        if ready()? {
            return Ok((key, false));
        }
        crate::chatgpt::check_plain_path(&dest).map_err(io::Error::other)?;
        let path = stage.path().with_extension("previous");
        fs::rename(&dest, &path)?;
        backup = Some(path);
    }
    if let Err(e) = fs::rename(stage.path(), &dest) {
        if ready()? {
            return Ok((key, false));
        }
        if let Some(path) = backup {
            if !dest.try_exists()? {
                fs::rename(path, &dest)?;
            }
        }
        return Err(e);
    }
    Ok((key, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(base: &Path) -> std::path::PathBuf {
        let src = base.join("source");
        fs::create_dir_all(src.join("bin/node_modules")).unwrap();
        for (file, data) in FILES.into_iter().zip(["{}", "node", "repl"]) {
            fs::write(src.join(file), data).unwrap();
        }
        src
    }

    #[test]
    fn concurrent_accounts_share_one_copy_then_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("runtime");
        let src = source(tmp.path());
        let run = || {
            std::thread::scope(|s| {
                let handles: Vec<_> = (0..6)
                    .map(|_| s.spawn(|| ensure(&root, &src).unwrap()))
                    .collect();
                let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
                assert_eq!(results.iter().filter(|r| r.1).count(), 1);
                assert!(results.iter().all(|r| r.0 == results[0].0));
                results[0].0.clone()
            })
        };
        let first = run();
        assert_eq!(first, "5b80548b59adfeac");
        assert!(!ensure(&root, &src).unwrap().1);
        fs::write(src.join(FILES[2]), "new!").unwrap();
        let next = run();
        assert_ne!(first, next);
        assert_eq!(installed(&root, &src), Some(next));
        assert!(root.join(first).is_dir());
    }

    #[test]
    fn repair_preserves_foreign_staging_and_fails_safely_on_missing_source() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("runtime");
        let src = source(tmp.path());
        let foreign = root.join(".staging-other");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("partial"), "keep").unwrap();
        let (key, _) = ensure(&root, &src).unwrap();
        let dest = root.join(&key);
        fs::write(dest.join(FILES[1]), "xxxx").unwrap();
        assert_eq!(ensure(&root, &src).unwrap(), (key.clone(), true));
        fs::remove_dir(dest.join("bin/node_modules")).unwrap();
        assert_eq!(ensure(&root, &src).unwrap(), (key, true));
        fs::remove_file(src.join(FILES[0])).unwrap();
        assert!(ensure(&root, &src).is_err());
        assert_eq!(fs::read(dest.join(FILES[1])).unwrap(), b"node");
        assert_eq!(fs::read(foreign.join("partial")).unwrap(), b"keep");
    }

    #[cfg(windows)]
    #[test]
    fn sharing_violation_does_not_displace_cache() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("runtime");
        let src = source(tmp.path());
        let (key, _) = ensure(&root, &src).unwrap();
        let file = root.join(&key).join(FILES[1]);
        let exclusive = File::options()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        assert!(ensure(&root, &src).is_err());
        drop(exclusive);
        assert!(!ensure(&root, &src).unwrap().1);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }

    #[test]
    fn check_local_runtime_when_requested() {
        let Some(dir) = std::env::var_os("AC_VERIFY_CUA_SOURCE") else {
            return;
        };
        let root = super::super::runtime_root().unwrap();
        let key = installed(&root, Path::new(&dir)).expect("installed desktop cache must match");
        let scratch = tempfile::tempdir().unwrap();
        let src = Path::new(&dir);
        let start = Instant::now();
        assert_eq!(ensure(scratch.path(), src).unwrap(), (key.clone(), true));
        let cold = start.elapsed();
        let start = Instant::now();
        assert_eq!(ensure(scratch.path(), src).unwrap(), (key.clone(), false));
        eprintln!(
            "shared_cua verification: cold={cold:?}, warm={:?}",
            start.elapsed()
        );
        assert_eq!(key, std::env::var("AC_VERIFY_CUA_KEY").unwrap());
    }
}
