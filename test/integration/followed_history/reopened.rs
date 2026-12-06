//! A following database opened again from its files keeps, in the new
//! life of its store of older row versions, the versions its replay
//! replaces (RULES.md D1502, D1546, D1607).

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Result;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::Value;

use super::{keys, primary};
use crate::common::rows;
use crate::replicated_state::committed;

/// A log storage giving one log, as a replica's driver gives its own.
pub(super) struct Given(pub(super) Arc<MemoryLog>);

impl LogStorage for Given {
    fn name(&self) -> &'static str {
        "given"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        Ok(Some(OpenedLog { log: Arc::clone(&self.0) as Arc<dyn Log>, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(Arc::clone(&self.0) as Arc<dyn Log>)
    }
}

/// A database opened from `fs` to follow `log`, given the records after
/// where it holds the log.
fn following(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    let mut records = log.read_from(Lsn(holds.0 + 1_u64));
    Standby::replay(&db, &mut records).unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D1546, D1607. A following database whose own
/// transaction ids ran far past the timestamps it was given, as its readers
/// take ids, is opened again from its checkpoint, twice, the second from a
/// checkpoint taken after its clock was moved past those ids. Each time a
/// snapshot held there reads its rows while a later update replays, the
/// version the replay replaced read back from this life of its store, not
/// refused as of an earlier life.
#[test]
fn a_reopened_following_database_reads_what_its_replay_replaced() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    let db = primary(&log);
    let mut standby = following(&fs, &log);
    for value in ["deux", "dos"] {
        for _ in 0..200 {
            assert_eq!(keys(&standby), ["1", "2"]);
        }
        standby.checkpoint().unwrap();
        drop(standby);
        standby = following(&fs, &log);
        let held = standby.session("APP");
        held.run("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").unwrap();
        let all = "SELECT K, V FROM T ORDER BY K";
        let before = rows(&held, all).unwrap();
        let mark = log.end();
        committed(&db, &[&format!("UPDATE T SET V = '{value}' WHERE K = 2")]);
        let mut records = log.read_from(mark);
        Standby::replay(&standby, &mut records).unwrap();
        assert_eq!(rows(&held, all), Ok(before), "the held snapshot reads the version replaced");
        held.commit().unwrap();
        assert_eq!(rows(&standby.session("APP"), all).unwrap(), ["1,one   ".to_owned(), format!("2,{value:<6}")]);
    }
}
