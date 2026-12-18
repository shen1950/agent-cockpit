//! Historical presence only. Open just the base file, never replay a WAL,
//! acquire a writer lock, create sidecars or export any row values.
use super::safe_path;
use std::{
    ffi::{c_char, c_int, c_void, CString},
    fs,
    path::Path,
    ptr,
};

type Handle = *mut c_void;
#[link(name = "winsqlite3", kind = "raw-dylib")]
extern "C" {
    fn sqlite3_open_v2(
        name: *const c_char,
        db: *mut Handle,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: Handle) -> c_int;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        n: c_int,
        stmt: *mut Handle,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: Handle) -> c_int;
    fn sqlite3_finalize(stmt: Handle) -> c_int;
    fn sqlite3_column_int(stmt: Handle, col: c_int) -> c_int;
    fn sqlite3_limit(db: Handle, kind: c_int, limit: c_int) -> c_int;
    fn sqlite3_progress_handler(
        db: Handle,
        n: c_int,
        cb: extern "C" fn(Handle) -> c_int,
        arg: Handle,
    );
}
struct Db(Handle);
impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.0);
        }
    }
}
extern "C" fn interrupt(_: Handle) -> c_int {
    1
}
impl Db {
    // The only possible output is a single 0/1. SQL is static, never from a file.
    fn exists(&self, sql: &'static str) -> bool {
        let Ok(query) = CString::new(sql) else {
            return false;
        };
        let mut stmt = ptr::null_mut();
        unsafe {
            if sqlite3_prepare_v2(self.0, query.as_ptr(), -1, &mut stmt, ptr::null_mut()) != 0
                || stmt.is_null()
            {
                return false;
            }
            let present = sqlite3_step(stmt) == 100 && sqlite3_column_int(stmt, 0) == 1;
            sqlite3_finalize(stmt);
            present
        }
    }
}

fn stable(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    for suffix in ["-wal", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::symlink_metadata(&file) {
            Ok(m) if m.is_file() && m.len() == 0 && safe_path(Path::new(&file)) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    let info = fs::metadata(path).ok()?;
    Some((info.len(), info.modified().ok()?))
}
// None reports deferred inspection, never an empty account list.
pub(super) fn history(path: &Path) -> Option<(bool, bool)> {
    if !safe_path(path)
        || !fs::metadata(path)
            .is_ok_and(|m| m.is_file() && (512..=1024 * 1024 * 1024).contains(&m.len()))
    {
        return Some((false, false));
    }
    let before = stable(path)?;
    let Some(name) = path.to_str() else {
        return Some((false, false));
    };
    let name = name
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('?', "%3F")
        .replace('\\', "/");
    let Ok(uri) = CString::new(format!("file:///{name}?mode=ro&immutable=1")) else {
        return Some((false, false));
    };
    let mut db = Db(ptr::null_mut());
    unsafe {
        // SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_PRIVATECACHE
        if sqlite3_open_v2(uri.as_ptr(), &mut db.0, 0x20041, ptr::null()) != 0 {
            return Some((false, false));
        }
        sqlite3_limit(db.0, 0, 256 * 1024);
        sqlite3_limit(db.0, 3, 32);
        sqlite3_progress_handler(db.0, 60000, interrupt, ptr::null_mut());
    }
    // Views, virtual tables, generated columns and expression indexes cannot
    // provide evidence. NOT INDEXED checks an actual stored row.
    let accounts=db.exists("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table'
            AND name='account_profiles' AND upper(sql) LIKE 'CREATE TABLE %')")
        && db.exists("SELECT EXISTS(SELECT 1 FROM pragma_table_xinfo('account_profiles')
            WHERE name='account_id' AND hidden=0)")
        && db.exists("SELECT EXISTS(SELECT 1 FROM account_profiles NOT INDEXED
            WHERE typeof(account_id) IN ('text','integer') AND length(trim(account_id)) BETWEEN 1 AND 256
            AND trim(account_id) GLOB '*[^0]*'
            AND lower(trim(account_id)) NOT IN ('-1','guest','anonymous','null','default','undefined','unknown'))");
    let plans=db.exists("SELECT EXISTS(SELECT 1 FROM sqlite_master m, pragma_table_xinfo(m.name) c
            WHERE m.type='table' AND m.name IN ('partner_plan_snapshots','subscription_snapshots')
            AND upper(m.sql) LIKE 'CREATE TABLE %' AND c.name='subscription_status' AND c.hidden=0)");
    (stable(path)? == before).then_some((accounts, plans))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_presence_ignores_views_and_active_writes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("main.sqlite");
        let execute = |sql: &'static str| {
            let mut db = Db(ptr::null_mut());
            let path = CString::new(p.to_str().unwrap()).unwrap();
            unsafe {
                assert_eq!(sqlite3_open_v2(path.as_ptr(), &mut db.0, 6, ptr::null()), 0);
            }
            db.exists(sql);
        };
        execute("CREATE VIEW account_profiles AS SELECT 'private' AS account_id");
        assert_eq!(history(&p), Some((false, false)));
        execute("DROP VIEW account_profiles");
        execute("CREATE TABLE account_profiles(account_id TEXT)");
        execute("INSERT INTO account_profiles VALUES ('guest')");
        assert_eq!(history(&p), Some((false, false)));
        execute("CREATE TABLE subscription_snapshots(subscription_status TEXT)");
        execute("INSERT INTO account_profiles VALUES ('private')");
        let before = fs::read(&p).unwrap();
        assert_eq!(history(&p), Some((true, true)));
        assert_eq!(fs::read(&p).unwrap(), before);
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
        let wal = d.path().join("main.sqlite-wal");
        fs::write(&wal, b"active").unwrap();
        assert_eq!(history(&p), None);
        assert_eq!(fs::read(&wal).unwrap(), b"active");
    }
    #[test]
    fn rejects_invalid_db_without_sidecars() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("main.sqlite");
        fs::write(&p, [0u8; 1024]).unwrap();
        assert_eq!(history(&p), Some((false, false)));
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }
}
