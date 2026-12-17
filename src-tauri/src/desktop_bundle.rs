//! Read only the root package.json in a bounded ASAR. No extraction, scripts or
//! archive paths are followed. A version directory is evidence, never a launch target.
use super::{is_link, local};
use crate::discover::norm;
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

fn ordinary(path: &Path) -> bool {
    local(path)
        && !path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
        && path
            .ancestors()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .all(|p| !is_link(p))
}

// Only one unambiguous, same-product runtime in versions/<semver>.
// Never assume that the newest of several installs is the current one.
pub(crate) fn versioned(entry: &Path) -> Option<PathBuf> {
    if !entry.extension()?.eq_ignore_ascii_case("exe") || !entry.is_file() {
        return None;
    }
    let stem = entry.file_stem()?.to_str()?;
    if stem.len() < 3
        || matches!(
            stem.to_ascii_lowercase().as_str(),
            "launcher" | "update" | "setup" | "app" | "code" | "electron"
        )
    {
        return None;
    }
    let versions = entry.parent()?.join("versions");
    if !versions.is_dir() || !ordinary(&versions) {
        return None;
    }
    let mut found = None;
    for (i, row) in fs::read_dir(&versions).ok()?.enumerate() {
        if i >= 24 {
            return None;
        }
        let dir = row.ok()?.path();
        let version = dir.file_name()?.to_str()?;
        if !version.contains('.')
            || !version
                .split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        if is_link(&dir) || !dir.is_dir() {
            return None;
        }
        for leaf in [format!("{stem}.exe"), format!("{stem}-app.exe")] {
            let exe = dir.join(leaf);
            if exe.is_file() {
                if found.is_some() || is_link(&exe) {
                    return None;
                }
                found = Some(exe);
            }
        }
    }
    found
}

#[derive(Deserialize)]
struct Header {
    files: Packages,
}
#[derive(Deserialize)]
struct Packages {
    #[serde(rename = "package.json")]
    pkg: Entry,
}
#[derive(Deserialize)]
struct Entry {
    offset: String,
    size: u64,
    #[serde(default)]
    unpacked: bool,
    link: Option<String>,
}

fn root_package(mut f: fs::File, budget: &mut usize) -> Option<Value> {
    let meta = f.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut prefix = [0; 16];
    f.read_exact(&mut prefix).ok()?;
    let word = |i: usize| u32::from_le_bytes(prefix[i..i + 4].try_into().unwrap()) as usize;
    let (header, payload, len) = (word(4), word(8), word(12));
    if word(0) != 4
        || header > 12 * 1024 * 1024
        || len > header
        || header != payload.checked_add(4)?
        || header != 8 + len.next_multiple_of(4)
        || header > *budget
    {
        return None;
    }
    *budget -= header;
    let mut bytes = vec![0; len];
    f.read_exact(&mut bytes).ok()?;
    let pkg = serde_json::from_slice::<Header>(&bytes).ok()?.files.pkg;
    if pkg.link.is_some() || pkg.unpacked || pkg.size > 256 * 1024 || pkg.size > *budget as u64 {
        return None;
    }
    let start = (8 + header as u64).checked_add(pkg.offset.parse().ok()?)?;
    if start.checked_add(pkg.size)? > meta.len() {
        return None;
    }
    *budget -= pkg.size as usize;
    f.seek(SeekFrom::Start(start)).ok()?;
    bytes.resize(pkg.size as usize, 0);
    f.read_exact(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn packed(entry: &Path, budget: &mut usize) -> Option<Value> {
    if *budget == 0 || !entry.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    if !ordinary(entry) {
        return None;
    }
    let archive = |p: &Path| p.parent().unwrap().join("resources/app.asar");
    let mut path = archive(entry);
    if !path.is_file() {
        path = archive(&versioned(entry)?);
    }
    if !ordinary(&path) {
        return None;
    }
    let pkg = root_package(fs::File::open(path).ok()?, budget)?;
    let stem = norm(entry.file_stem()?.to_str()?);
    if stem.len() < 3
        || !["productName", "name"]
            .iter()
            .any(|k| pkg[*k].as_str().is_some_and(|v| norm(v) == stem))
    {
        return None;
    }
    Some(pkg)
}

// The UI polls every few seconds. Cache the manifest check by archive generation.
// Never let a version folder take precedence over the primary application.
pub(crate) fn verified_runtime(entry: &Path) -> Option<PathBuf> {
    use std::sync::{Mutex, OnceLock};
    use std::time::SystemTime;
    type Cache = std::collections::BTreeMap<(PathBuf, PathBuf), (SystemTime, u64, bool)>;
    static CHECKS: OnceLock<Mutex<Cache>> = OnceLock::new();
    let base = entry.parent()?;
    if base.join("resources/app.asar").exists() || base.join("resources/app/package.json").exists()
    {
        return None;
    }
    let child = versioned(entry)?;
    let path = child.parent()?.join("resources/app.asar");
    if !ordinary(&path) {
        return None;
    }
    let meta = fs::metadata(&path).ok()?;
    let (stamp, len) = (meta.modified().ok()?, meta.len());
    let key = (entry.to_owned(), path);
    let cache = CHECKS.get_or_init(Default::default);
    if let Some((t, n, ok)) = cache.lock().ok()?.get(&key).copied() {
        if t == stamp && n == len {
            return ok.then_some(child);
        }
    }
    let mut budget = 13 * 1024 * 1024;
    let ok = packed(entry, &mut budget).is_some();
    let mut cache = cache.lock().ok()?;
    if cache.len() >= 128 {
        cache.clear()
    }
    cache.insert(key, (stamp, len, ok));
    ok.then_some(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn archive_ownership_and_offsets_are_checked() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let entry = root.join("Sample AI.exe");
        fs::write(&entry, b"x").unwrap();
        let dir = root.join("versions/1.2.3");
        fs::create_dir_all(dir.join("resources")).unwrap();
        let exe = dir.join("Sample AI-app.exe");
        fs::write(&exe, b"x").unwrap();
        assert_eq!(versioned(&entry), Some(exe));
        let write = |name: &str, offset: &str| {
            let data =
                serde_json::json!({"productName":name,"description":"AI assistant"}).to_string();
            let head =
                serde_json::json!({"files":{"package.json":{"size":data.len(),"offset":offset}}})
                    .to_string();
            let len = head.len() as u32;
            let padded = len.next_multiple_of(4);
            let mut f = fs::File::create(dir.join("resources/app.asar")).unwrap();
            for x in [4, padded + 8, padded + 4, len] {
                f.write_all(&x.to_le_bytes()).unwrap()
            }
            f.write_all(head.as_bytes()).unwrap();
            f.write_all(&vec![0; (padded - len) as usize]).unwrap();
            f.write_all(data.as_bytes()).unwrap();
        };
        write("Other", "0");
        assert!(verified_runtime(&entry).is_none());
        assert!(packed(&entry, &mut 4096).is_none());
        write("Sample AI", "18446744073709551615");
        assert!(packed(&entry, &mut 4096).is_none());
        write("Sample AI", "0");
        assert!(packed(&entry, &mut 4).is_none());
        assert_eq!(
            packed(&entry, &mut 4096).unwrap()["description"],
            "AI assistant"
        );
        let child = verified_runtime(&entry).unwrap();
        let trace = |source: &str, path: &Path| super::super::ProgramTrace {
            source: source.into(),
            executable: true,
            path: path.display().to_string(),
            ..Default::default()
        };
        let mut traces = [trace("registry", &entry), trace("process", &child)];
        super::super::fold_versioned_processes(&mut traces);
        assert_eq!(traces[1].path, traces[0].path);
        fs::write(dir.join("Sample AI.exe"), b"x").unwrap();
        assert!(versioned(&entry).is_none());
    }
}
