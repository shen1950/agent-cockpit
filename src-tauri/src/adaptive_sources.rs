//! Metadata evidence is advisory. It cannot authorize launching, swapping,
//! associating a balance with an identity, or selecting a login directory.
#[path = "adaptive_database.rs"]
mod database;
use super::meter::safe_path;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Default, Debug, Clone, serde::Serialize)]
pub(super) struct Sources {
    pub profile: bool,
    pub records: BTreeSet<&'static str>,
    pub plan_schema: bool,
    pub deferred: bool,
    pub ambiguous: bool,
    pub files: usize,
    #[serde(skip)]
    pub snapshot: Option<PathBuf>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Account {
    uid: Option<serde_json::Value>,
    user_id: Option<serde_json::Value>,
    account_id: Option<serde_json::Value>,
    #[serde(rename = "userId")]
    user_camel: Option<serde_json::Value>,
    #[serde(rename = "accountId")]
    account_camel: Option<serde_json::Value>,
}
impl Account {
    fn present(&self) -> bool {
        [
            &self.uid,
            &self.user_id,
            &self.account_id,
            &self.user_camel,
            &self.account_camel,
        ]
        .into_iter()
        .flatten()
        .any(|v| super::meter::identity(v).is_some())
    }
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Snapshot {
    primary: Option<Account>,
    account: Option<Account>,
}
fn record(file: &Path) -> bool {
    if !safe_path(file) {
        return false;
    }
    let Ok(f) = fs::File::open(file) else {
        return false;
    };
    const LIMIT: u64 = 32 * 1024;
    let Ok(m) = f.metadata() else { return false };
    if !m.is_file() || m.len() > LIMIT {
        return false;
    }
    let mut bytes = Vec::new();
    if f.take(LIMIT + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 != m.len() {
        return false;
    }
    serde_json::from_slice::<Account>(&bytes).is_ok_and(|a| a.present())
        || serde_json::from_slice::<Snapshot>(&bytes).is_ok_and(|d| {
            d.primary.is_some_and(|a| a.present()) || d.account.is_some_and(|a| a.present())
        })
}
fn regular(base: &Path, relative: &str) -> bool {
    let f = base.join(relative);
    safe_path(&f) && fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() > 0)
}
fn inspect(root: &Path, slug: &str, exact: bool, out: &mut Sources) {
    if !safe_path(root) || !root.is_dir() {
        return;
    }
    // Keep the location private. Multiple roots or files disable selection.
    let count = super::meter::snapshot_count(root);
    if count > 0 {
        out.files += count;
        out.snapshot = (out.files == 1 && exact).then(|| root.to_owned());
    }
    out.profile |= (regular(root, "Local State") && regular(root, "Preferences"))
        || (regular(root, "User Data/Local State")
            && regular(root, "User Data/Default/Preferences"))
        || regular(root, "User/globalStorage/state.vscdb");
    for rel in [
        "account-snapshot.json",
        "profile/account-snapshot.json",
        "storage/skeleton/account-snapshot.json",
        "account-profile.json",
    ] {
        if record(&root.join(rel)) {
            out.records.insert("snapshot");
            break;
        }
    }
    if record(&root.join("last_sync_account.json"))
        || record(&root.join(format!("{slug}-drive/last_sync_account.json")))
    {
        out.records.insert("sync");
    }
    for file in ["main.sqlite", "accounts.sqlite", "accounts.db"] {
        let Some((account, plan)) = database::history(&root.join(file)) else {
            out.deferred = true;
            continue;
        };
        if account {
            out.records.insert("database");
        }
        out.plan_schema |= plan;
    }
}
fn slug(stem: &str) -> Option<String> {
    // Never discard a product/channel suffix (e.g. AI, CN, Pro).
    let lower = stem.to_ascii_lowercase();
    let base = lower.strip_suffix(" launcher").unwrap_or(&lower);
    let s = crate::discover::norm(base);
    (s.len() >= 3
        && s.len() <= 64
        && s.bytes().all(|b| b.is_ascii_alphanumeric())
        && !matches!(
            s.as_str(),
            "app"
                | "user"
                | "data"
                | "browser"
                | "microsoft"
                | "google"
                | "launcher"
                | "electron"
                | "agent"
                | "code"
                | "agentcockpit"
        ))
    .then_some(s)
}
pub(crate) fn same_source_name(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    a.eq_ignore_ascii_case(b)
        || a.to_str()
            .and_then(slug)
            .zip(b.to_str().and_then(slug))
            .is_some_and(|(a, b)| a == b)
}
fn dashed(stem: &str) -> String {
    let mut s = String::new();
    let mut lower = false;
    for c in stem.chars() {
        if matches!(c, ' ' | '-' | '_') || lower && c.is_ascii_uppercase() {
            if !s.ends_with('-') {
                s.push('-');
            }
        }
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase())
        }
        lower = c.is_ascii_lowercase();
    }
    s
}
// Resolve only a same-name sibling of the trusted relocated cockpit home.
// Never traverse a link chosen by the client, or follow a profile swap.
fn relocated(leaf: &str) -> Option<PathBuf> {
    let home = crate::registry::home();
    if !safe_path(&home) {
        return None;
    }
    let data = super::profiles::root()?;
    let base = data.parent()?;
    if !base.file_name()?.eq_ignore_ascii_case(".agent-cockpit") {
        return None;
    }
    let expected = base.parent()?.join(leaf);
    if !safe_path(&expected) || !expected.is_dir() {
        return None;
    }
    let src = home.join(leaf);
    if !crate::registry::is_reparse_point(&src) {
        return None;
    }
    let target = fs::read_link(&src).ok()?;
    let raw = target.to_str()?;
    let dest = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix(r"\??\"))
        .unwrap_or(raw);
    crate::procs::profile_windows::same_path(Path::new(dest), &expected).then_some(expected)
}
pub(super) fn discover(exe: &Path, mut allowed: impl FnMut(&Path) -> bool) -> Sources {
    let mut out = Sources::default();
    if !exe
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
    {
        return out;
    }
    let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) else {
        return out;
    };
    let Some(id) = slug(stem) else {
        // Non-ASCII names still support exact AppData matches.
        if stem.chars().count() >= 3
            && stem
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            && !stem.is_ascii()
        {
            for base in ["APPDATA", "LOCALAPPDATA"]
                .iter()
                .filter_map(std::env::var_os)
            {
                let root = PathBuf::from(base).join(stem);
                if safe_path(&root) && root.is_dir() && allowed(&root) {
                    inspect(&root, stem, true, &mut out)
                }
            }
        }
        return out;
    };
    for key in ["APPDATA", "LOCALAPPDATA"] {
        let Some(base) = std::env::var_os(key).map(PathBuf::from) else {
            continue;
        };
        if !safe_path(&base) {
            continue;
        }
        for leaf in [
            stem.to_owned(),
            format!("com.{id}.app.stable"),
            format!("ai.{id}.desktop"),
        ] {
            let root = base.join(&leaf);
            if safe_path(&root) && root.is_dir() && allowed(&root) {
                inspect(&root, &id, leaf == stem, &mut out);
            }
        }
    }
    let mut leaves = BTreeSet::from([format!(".{id}"), format!(".{}", dashed(stem))]);
    if let Some((base, suffix)) = dashed(stem).rsplit_once('-') {
        leaves.insert(format!(".{}-{}", base.replace('-', ""), suffix));
    }
    for leaf in leaves {
        if !allowed(&crate::registry::home().join(&leaf)) {
            continue;
        }
        if let Some(path) = relocated(&leaf).filter(|p| allowed(p)) {
            inspect(&path, &id, false, &mut out);
        }
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keep_channel_and_ignore_unrelated_data() {
        assert_eq!(
            slug("North Star CN Launcher").as_deref(),
            Some("northstarcn")
        );
        assert_eq!(dashed("NorthStarAI"), "north-star-ai");
        assert!(same_source_name(
            "North Star".as_ref(),
            "NorthStar Launcher".as_ref()
        ));
        assert!(!same_source_name(
            "NorthStar".as_ref(),
            "NorthStarCN".as_ref()
        ));
        for bad in [
            "App",
            "../other",
            "C:bad",
            "a.b",
            "Code",
            "Agent Cockpit",
            "Browser",
        ] {
            assert!(slug(bad).is_none());
        }
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        for name in [
            "Local State",
            "Preferences",
            "usage-log.json",
            "user-state.json",
            "auth.json",
        ] {
            fs::write(p.join(name), br#"{"user_id":"private","remaining":100}"#).unwrap();
        }
        let mut out = Sources::default();
        inspect(p, "north", true, &mut out);
        assert!(out.profile && out.records.is_empty() && !out.plan_schema);
        fs::create_dir_all(p.join("storage/skeleton")).unwrap();
        fs::write(
            p.join("storage/skeleton/account-snapshot.json"),
            br#"{"primary":{"uid":"private","editionType":"pro"}}"#,
        )
        .unwrap();
        fs::create_dir_all(p.join("north-drive")).unwrap();
        fs::write(
            p.join("north-drive/last_sync_account.json"),
            br#"{"account_id":"","user_id":27}"#,
        )
        .unwrap();
        inspect(p, "north", true, &mut out);
        assert_eq!(out.records, BTreeSet::from(["snapshot", "sync"]));
        assert!(!serde_json::to_string(&out).unwrap().contains("private"));
        assert!(super::super::meter::read(p).is_none());
        let other = tempfile::tempdir().unwrap();
        for dir in [p, other.path()] {
            fs::write(dir.join("quota.json"), br#"{"remaining":1}"#).unwrap();
            inspect(dir, "north", true, &mut out);
            assert!(serde_json::to_value(&out)
                .unwrap()
                .get("snapshot")
                .is_none());
            let mut derived = Sources::default();
            inspect(dir, "north", false, &mut derived);
            assert_eq!(derived.files, 1);
            assert!(derived.snapshot.is_none());
        }
        assert_eq!(out.files, 2);
        assert!(out.snapshot.is_none());
    }
}
