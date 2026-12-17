//! Focus-only observations. Neither the process command line nor its profile path
//! can be used to open a program, read a user's files or infer an account.
use super::{dedicated_name, fingerprint, same_path, strict_profile};
use crate::{
    chatgpt::windows,
    procs::{self, ProcInfo},
};
use std::{collections::HashMap, ffi::OsString, path::Path};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub(super) struct Window {
    pub pid: u32,
    pub id: String,
}
fn invalid_profile(args: &[OsString]) -> bool {
    strict_profile(args).is_none()
        && args.iter().skip(1).any(|arg| {
            let a = arg.to_string_lossy().to_ascii_lowercase();
            ["--user-data-dir", "--client-profile", "--profile"]
                .iter()
                .any(|flag| a.starts_with(flag))
        })
}
fn main_process(args: &[OsString]) -> bool {
    !args.is_empty()
        && !invalid_profile(args)
        && args.iter().skip(1).all(|a| {
            a.to_str().is_some_and(|s| {
                !s.starts_with("--type=")
                    && s != "--type"
                    && s != "--"
                    && !s.starts_with("--utility-sub-type")
                    && !s.starts_with("--crashpad")
            })
        })
}

pub(super) fn collect(entry: &Path, runtime: &Path, snap: &HashMap<u32, ProcInfo>) -> Vec<Window> {
    if !dedicated_name(entry)
        || !dedicated_name(runtime)
        || !crate::software_probe::local(runtime)
        || !runtime
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
    {
        return vec![];
    }
    let Some(name) = runtime.file_name().and_then(|n| n.to_str()) else {
        return vec![];
    };
    let ids: Vec<_> = snap
        .iter()
        .filter(|(_, p)| p.name.eq_ignore_ascii_case(name))
        .map(|(&pid, _)| Pid::from_u32(pid))
        .collect();
    if ids.is_empty() {
        return vec![];
    }
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let physical = runtime
        .components()
        .any(|p| p.as_os_str().eq_ignore_ascii_case("WindowsApps"))
        .then(|| std::fs::canonicalize(runtime).ok())
        .flatten();
    let owned = |p: &sysinfo::Process| {
        p.exe().is_some_and(|path| {
            same_path(path, runtime) || physical.as_ref().is_some_and(|real| same_path(path, real))
        })
    };
    let mut result = Vec::new();
    for (pid, p) in sys.processes() {
        if !owned(p) || !main_process(p.cmd()) || !windows::visible(&[pid.as_u32()]) {
            continue;
        }
        // With no explicit profile argument, require an actual renderer child,
        // never two windows of one process or two background helpers.
        let profile = strict_profile(p.cmd());
        if let Some(path) = &profile {
            if procs::profile_windows::under_root(path, &procs::profile_windows::root())
                || super::root().is_some_and(|base| procs::profile_windows::under_root(path, &base))
            {
                continue;
            }
        } else if !sys.processes().values().any(|child| {
            child.parent() == Some(*pid)
                && child.start_time() >= p.start_time()
                && owned(child)
                && child.cmd().iter().any(|s| s == "--type=renderer")
        }) {
            continue;
        }
        let pid = pid.as_u32();
        let id = fingerprint(&format!(
            "{}\0{}\0{pid}\0{}\0{profile:?}",
            entry.display(),
            runtime.display(),
            p.start_time()
        ));
        result.push(Window { pid, id });
    }
    result.sort_by_key(|w| w.pid);
    result
}
#[test]
fn renderer_and_utility_are_not_additional_main_processes() {
    assert!(main_process(&["test.exe".into()]));
    for arg in [
        "--type=renderer",
        "--type=utility",
        "--type=gpu-process",
        "--type",
        "--crashpad-handler",
        "--profile-directory=Bad",
        "--user-data-dir=relative",
    ] {
        assert!(!main_process(&["test.exe".into(), arg.into()]));
    }
}
