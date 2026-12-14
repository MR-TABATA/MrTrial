//! 記録の置き場。
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// 既定の記録（`~/.mrtrial/try.db`）。
pub fn default_db_path() -> Result<PathBuf> {
    let home = std::env::var("HOME").context(crate::tr!("環境変数 HOME が設定されていません", "The HOME environment variable is not set"))?;
    db_path_under(Path::new(&home))
}

/// 以前の名前（MrConcierge）の記録があり、新しい記録がまだ無ければ、写してから返す。元は残す。
fn db_path_under(home: &Path) -> Result<PathBuf> {
    let new = home.join(".mrtrial").join("try.db");
    let old = home.join(".concierge").join("try.db");
    if !new.exists() && old.exists() {
        let dir = home.join(".mrtrial");
        std::fs::create_dir_all(&dir)?;
        // 途中で失敗しても、半端な記録を本物にしない（別名に作ってから、名前を変える）
        let part = dir.join(format!("try.db.part-{}", std::process::id()));
        let _ = std::fs::remove_file(&part);
        let copied = (|| -> Result<()> {
            let conn = rusqlite::Connection::open_with_flags(&old, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            conn.execute("VACUUM INTO ?1", [part.to_string_lossy().into_owned()])?;
            std::fs::rename(&part, &new)?;
            Ok(())
        })();
        if let Err(e) = copied {
            let _ = std::fs::remove_file(&part);
            return Err(e.context(crate::tf!("以前の記録 {} を、{} へ写せませんでした", "Could not copy the old record {} to {}", old.display(), new.display())));
        }
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_record_is_copied_once_and_the_original_is_kept() {
        let home = crate::ai_runner::TempWorkdir::new("mrtrial-test-home").unwrap();
        let home = home.path();
        assert_eq!(db_path_under(home).unwrap(), home.join(".mrtrial/try.db"));
        assert!(!home.join(".mrtrial").exists(), "以前の記録が無ければ、何も作らない");

        std::fs::create_dir_all(home.join(".concierge")).unwrap();
        let old = rusqlite::Connection::open(home.join(".concierge/try.db")).unwrap();
        old.execute_batch("CREATE TABLE t(v); INSERT INTO t VALUES (1);").unwrap();
        let new = db_path_under(home).unwrap();
        let count = |p: &Path| rusqlite::Connection::open(p).unwrap().query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((count(&new), count(&home.join(".concierge/try.db"))), (1, 1));
        old.execute("INSERT INTO t VALUES (2)", []).unwrap();
        assert_eq!(count(&db_path_under(home).unwrap()), 1, "写したあとは、上書きしない");
    }

    #[test]
    fn a_broken_old_record_is_an_error_and_leaves_nothing_behind() {
        let home = crate::ai_runner::TempWorkdir::new("mrtrial-test-home-bad").unwrap();
        let home = home.path();
        std::fs::create_dir_all(home.join(".concierge")).unwrap();
        std::fs::write(home.join(".concierge/try.db"), "not a database").unwrap();
        assert!(db_path_under(home).is_err());
        assert_eq!(std::fs::read_dir(home.join(".mrtrial")).unwrap().count(), 0);
    }
}
