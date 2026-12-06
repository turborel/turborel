//! \[DESIGN\] The node's hold on each database `turboreld` serves, and the
//! settings its operator changes with no session, taken again from its
//! configuration file on SIGHUP (RULES.md D2488, D3007). The hold,
//! DATABASE.HOLD and DATABASE.HOLD_MESSAGE, and STORAGE.MAX_BYTES are the
//! node's and kept nowhere, so the file is where the operator changes them
//! with no restart. SERVER.TLS_CLIENT_CA is the database's, logged and
//! kept, and the file changes it as a restart would. So a backup, whose
//! log another writes, leaves it as the log holds it, as it leaves one
//! given at its start (RULES.md D3322, D4070). A compute node's or a
//! follower's own database is no range, so its file sets it there, and
//! never in a range (RULES.md D4125). Each
//! database's file is its own, `--config` for the default and
//! `turboreld.toml` in the directory of one served beside it. A value
//! `--set` gave stays, as the command line wins at the start. A node's
//! setting the file no longer names goes back to its default, so taking a
//! line out lifts the hold, and a logged one stays as it is, as at a
//! start. A file that cannot be read changes nothing, and a value refused
//! leaves its setting as it was. Each failure is told on the database's
//! sink.
//! BACKUP.TARGETS, the node's bound on where backups go, is taken again
//! alike, a line taken out allowing every target again (RULES.md D3054),
//! and so is USERS.PINNED, a line taken out pinning no user (D3381).
//! So are a page node's CLUSTER.RANGES, CLUSTER.DROP_RANGES and the seed
//! of a range made new, which its watch takes within a tick (D3602), and
//! a compute node's and a follower's CLUSTER.RANGES likewise (D4124), and
//! its CLUSTER.RANGE_STORES, which keeps the ranges not yet placed in the
//! stores it names as it is taken (D3763). A seed setting, and
//! CLUSTER.DROP_RANGES, is taken only as its line changes from the file
//! read before, the start's or the last SIGHUP's. Each names an action
//! done once, and the page node empties the setting once it is done
//! (D3980, D3981), so a file still naming it would otherwise set it again
//! at the next SIGHUP. A range made new after would be seeded from the
//! same backup, or dropped.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, SqlError};
use turborel::settings::{Source, set_last};
use turborel::value::Value;

use crate::config_file;

/// The settings SIGHUP takes again, the hold's, those an operator
/// changes with no session, the targets backups may name, the users
/// pinned, the ranges a page node keeps, drops and seeds, and the stores
/// it keeps ranges apart in (RULES.md D2488, D3007, D3054, D3381, D3602,
/// D3608, D3763).
const RETAKEN: [&str; 14] = [
    "DATABASE.HOLD",
    "DATABASE.HOLD_MESSAGE",
    "STORAGE.MAX_BYTES",
    "SERVER.TLS_CLIENT_CA",
    "BACKUP.TARGETS",
    "USERS.PINNED",
    "CLUSTER.RANGES",
    "CLUSTER.DROP_RANGES",
    "CLUSTER.SEED_BACKUP",
    "CLUSTER.SEED_ARCHIVE",
    "CLUSTER.SEED_UNTIL_TIME",
    "CLUSTER.SEED_UNTIL_LSN",
    "CLUSTER.SEED_UNTIL_POINT",
    "CLUSTER.RANGE_STORES",
];

/// The settings of those retaken that name an action done once, the seed
/// and the drop, each taken only as its line changes (RULES.md D3980,
/// D3981).
const ONCE: [&str; 6] = [
    "CLUSTER.SEED_BACKUP",
    "CLUSTER.SEED_ARCHIVE",
    "CLUSTER.SEED_UNTIL_TIME",
    "CLUSTER.SEED_UNTIL_LSN",
    "CLUSTER.SEED_UNTIL_POINT",
    "CLUSTER.DROP_RANGES",
];

/// The file's line of each setting of `ONCE` as it was last read, its
/// value as text, none if it named none.
type OnceLines = Arc<Mutex<Vec<(&'static str, Option<String>)>>>;

/// The databases whose hold and settings SIGHUP takes again, by name, the
/// default's named by nothing.
pub(crate) type Holds = Arc<Mutex<BTreeMap<String, Held>>>;

/// A database whose hold SIGHUP takes again, with where it comes from.
#[derive(Clone)]
pub(crate) struct Held {
    /// The database.
    db: Database,
    /// Its configuration file, if it has one.
    file: Option<PathBuf>,
    /// The values `--set` gave it, which a file does not change.
    set: Vec<(String, Value)>,
    /// The file's lines of the settings of `ONCE` as last read.
    once: OnceLines,
}

impl Held {
    /// `db`, its hold taken from `file`, but for what `set` gives.
    pub(crate) fn new(db: Database, file: Option<PathBuf>, set: &[(String, Value)]) -> Held {
        let set = set.iter().filter(|(n, _)| RETAKEN.iter().any(|h| h.eq_ignore_ascii_case(n.trim()))).cloned().collect();
        let mut held = Held { db, file, set, once: OnceLines::default() };
        // A file not read now names none, so its first read sets any.
        let lines = held.entries().map_or_else(|_| once_lines(&[]), |entries| once_lines(&entries));
        held.once = Arc::new(Mutex::new(lines));
        held
    }

    /// Reads its file again and sets the hold and the other settings
    /// retaken as the file says, each setting `--set` gave kept, and each
    /// of the database's kept while its group holds its changes. Each of
    /// the node's the file does not name is put back to its default, and
    /// each logged one it does not name stays (`kept_unnamed`). Those the
    /// file names are set first, the message before the hold, and those it
    /// does not are put back after, the hold before the message. So a
    /// client turned away is told the message the file now gives, never the
    /// one before nor none. Each failure is told on its database's sink,
    /// the setting it is of left as it was.
    pub(crate) fn retake(&self) {
        let entries = match self.entries() {
            Ok(entries) => entries,
            Err(why) => return self.told(&why),
        };
        let unchanged = self.once_unchanged(&entries);
        let own =
            RETAKEN.iter().filter(|h| !self.set.iter().any(|(n, _)| h.eq_ignore_ascii_case(n.trim()))).filter(|h| !unchanged.contains(*h));
        let held = self.db.held_by_its_group().unwrap_or(false);
        let own = own.filter(|h| !held || crate::of_the_node(&self.db, h));
        let named = own.map(|name| (*name, entries.iter().find(|e| e.name.eq_ignore_ascii_case(name)).map(|e| &e.value)));
        let (mut given, gone): (Vec<_>, Vec<_>) = named.partition(|(_, value)| value.is_some());
        let mut gone: Vec<_> = gone.into_iter().filter(|(name, _)| !self.kept_unnamed(name)).collect();
        given.sort_by_key(|(name, _)| set_last(name));
        gone.sort_by_key(|(name, _)| !set_last(name));
        let set = given.into_iter().filter_map(|(name, value)| Some((name, self.db.set_setting(name, value?))));
        let reset = gone.into_iter().map(|(name, _)| (name, self.db.reset_setting(name)));
        for (name, done) in set.chain(reset) {
            if let Err(e) = done {
                self.told(&format!("cannot set {name}: {e}"));
            }
        }
    }

    /// The settings of `ONCE` whose lines in `entries` are as the file's
    /// last read had them, which are not taken, as the module says. The
    /// lines are kept as read now.
    fn once_unchanged(&self, entries: &[config_file::Entry]) -> Vec<&'static str> {
        let now = once_lines(entries);
        let mut last = self.once.lock().unwrap_or_else(PoisonError::into_inner);
        let unchanged = now.iter().zip(last.iter()).filter(|(n, l)| n == l).map(|((name, _), _)| *name).collect();
        *last = now;
        unchanged
    }

    /// Whether the setting `name` stays as it is when the file does not
    /// name it. A logged setting does, as SQL sets it too and a start
    /// leaves the value kept, and so does one not declared. A node's
    /// setting does not, as a start without the line would give its
    /// default, unless it holds its default already and has nothing to put
    /// back (RULES.md D3007).
    fn kept_unnamed(&self, name: &str) -> bool {
        let listed = self.db.settings().unwrap_or_default();
        !listed.iter().any(|l| l.definition.node && l.source != Source::Default && l.definition.name.eq_ignore_ascii_case(name))
    }

    /// The entries of its file read again, none if it has none.
    fn entries(&self) -> Result<Vec<config_file::Entry>, String> {
        let Some(path) = &self.file else { return Ok(Vec::new()) };
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        config_file::read(&text).map_err(|refusal| format!("{}:{refusal}", path.display()))
    }

    /// Tells `why` a setting was not taken again on its database's sink.
    fn told(&self, why: &str) {
        let msg = format!("[DESIGN] SIGHUP kept the setting as it was: {why}");
        self.db.tell(&Event::Failed(SqlError::new(Code::Api, msg)));
    }
}

/// The line of each setting of `ONCE` in `entries`, its value as text.
fn once_lines(entries: &[config_file::Entry]) -> Vec<(&'static str, Option<String>)> {
    let line = |name: &str| entries.iter().find(|e| e.name.eq_ignore_ascii_case(name)).map(|e| e.value.to_string());
    ONCE.iter().map(|name| (*name, line(name))).collect()
}

/// \[DESIGN\] RULES.md D2489. Held while the holds are taken again, so
/// retakes run one at a time.
static RETAKING: Mutex<()> = Mutex::new(());

/// \[DESIGN\] RULES.md D2489. Takes the hold of each database `holds`
/// holds again, one retake at a time. Each SIGHUP retakes on a thread of
/// its own, so two close together would otherwise interleave, one that
/// read the file before it was changed setting the hold after the other
/// put the message back, and a client would be refused without the
/// message. One at a time, the later reads the file last and wins. The
/// holds are locked only to be listed, never while a file is read, so a
/// slow disk stalls nothing else that lists them.
pub(crate) fn retake_all(holds: &Holds) {
    let _alone = RETAKING.lock().unwrap_or_else(PoisonError::into_inner);
    let held: Vec<Held> = holds.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect();
    held.iter().for_each(Held::retake);
}

#[cfg(test)]
mod tests {
    use turborel_test_support::Scratch;

    use super::*;

    /// The names of the settings changed, in the order they changed.
    #[derive(Clone, Default)]
    struct Changes(Arc<Mutex<Vec<String>>>);

    impl turborel::diagnostics::Diagnostics for Changes {
        fn event(&self, event: &Event) {
            if let Event::SettingChanged { name, .. } = event {
                self.0.lock().unwrap().push(name.clone());
            }
        }
    }

    /// Verifies: [DESIGN] RULES.md D2488, D2489. A reload that puts a hold
    /// on sets its message first, and one that lifts it puts the hold back
    /// first, so no login in between is told the default text in place of
    /// the file's. Regression test (R-TEST-7). The hold was set before its
    /// message, and a client refused at that moment was told the default.
    #[test]
    fn a_reload_tells_no_refusal_without_its_message() {
        let scratch = Scratch::new("turboreld-held-order");
        let file = scratch.path("turboreld.toml");
        let (db, changes) = (Database::new(), Changes::default());
        db.set_diagnostics(Box::new(changes.clone())).unwrap();
        let held = Held::new(db, Some(file.clone()), &[]);
        std::fs::write(&file, "[DATABASE]\nHOLD = 'REFUSED'\nHOLD_MESSAGE = 'moved'\n").unwrap();
        held.retake();
        assert_eq!(*changes.0.lock().unwrap(), ["DATABASE.HOLD_MESSAGE", "DATABASE.HOLD"], "put on");
        changes.0.lock().unwrap().clear();
        std::fs::write(&file, "").unwrap();
        held.retake();
        assert_eq!(*changes.0.lock().unwrap(), ["DATABASE.HOLD", "DATABASE.HOLD_MESSAGE"], "lifted");
    }

    /// At each setting changed, whether retakes were held off and whether
    /// `holds` was locked.
    struct Locked(Holds, Arc<Mutex<Vec<(bool, bool)>>>);

    impl turborel::diagnostics::Diagnostics for Locked {
        fn event(&self, event: &Event) {
            if matches!(event, Event::SettingChanged { .. }) {
                self.1.lock().unwrap().push((RETAKING.try_lock().is_err(), self.0.try_lock().is_err()));
            }
        }
    }

    /// Verifies: [DESIGN] RULES.md D2489. Every database's hold is taken
    /// again holding off any other retake, its file read and its settings
    /// set alike, so retakes of two SIGHUPs close together run one after
    /// the other and none sets a hold from a file read before the other's
    /// reset. The holds themselves are not locked meanwhile. Regression test
    /// (R-TEST-7). The retakes ran at once, and a hold set from the file as
    /// it was refused a client with the default text.
    #[test]
    fn retakes_run_one_at_a_time() {
        let scratch = Scratch::new("turboreld-held-alone");
        let file = scratch.path("turboreld.toml");
        let (db, holds, seen) = (Database::new(), Holds::default(), Arc::new(Mutex::new(Vec::new())));
        db.set_diagnostics(Box::new(Locked(Arc::clone(&holds), Arc::clone(&seen)))).unwrap();
        holds.lock().unwrap().insert(String::new(), Held::new(db, Some(file.clone()), &[]));
        std::fs::write(&file, "[DATABASE]\nHOLD = 'REFUSED'\nHOLD_MESSAGE = 'moved'\n").unwrap();
        retake_all(&holds);
        assert_eq!(*seen.lock().unwrap(), [(true, false), (true, false)], "both set alone, the holds free");
    }

    /// The value of `name` in `db`, as text.
    fn value(db: &Database, name: &str) -> String {
        db.setting(name).unwrap().to_string()
    }

    /// Verifies: [DESIGN] RULES.md D2485, D2486, D2488. A reload takes the
    /// hold and its message from the file as it now is. A line taken out
    /// puts its setting back to its default, so the hold is lifted. A value
    /// `--set` gave stays whatever the file says. A file that cannot be
    /// read, and a value refused, leave the hold as it was. MC/DC of a
    /// setting taken from the file, named there and not given by `--set`
    /// (taken), not named (its default), and given by `--set` (kept).
    #[test]
    fn a_reload_takes_the_hold_from_the_file_as_it_is() {
        let scratch = Scratch::new("turboreld-held");
        let file = scratch.path("turboreld.toml");
        let db = Database::new();
        let held = Held::new(db.clone(), Some(file.clone()), &[]);
        std::fs::write(&file, "[DATABASE]\nHOLD = 'REFUSED'\nHOLD_MESSAGE = 'moved, call support'\n").unwrap();
        held.retake();
        assert_eq!((value(&db, "DATABASE.HOLD"), value(&db, "DATABASE.HOLD_MESSAGE")), ("REFUSED".into(), "moved, call support".into()));
        std::fs::write(&file, "[DATABASE]\nHOLD = 'READ_ONLY'\n").unwrap();
        held.retake();
        assert_eq!((value(&db, "DATABASE.HOLD"), value(&db, "DATABASE.HOLD_MESSAGE")), ("READ_ONLY".into(), String::new()));
        std::fs::write(&file, "[DATABASE]\nHOLD = 'NEVER'\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "DATABASE.HOLD"), "READ_ONLY", "a value refused");
        std::fs::write(&file, "[DATABASE\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "DATABASE.HOLD"), "READ_ONLY", "a file not of the subset");
        std::fs::remove_file(&file).unwrap();
        held.retake();
        assert_eq!(value(&db, "DATABASE.HOLD"), "READ_ONLY", "a file not there");
        std::fs::write(&file, "[SERVER]\nWORKERS = 2\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "DATABASE.HOLD"), "OFF", "lifted as the line went");
        let given = [("database.hold".to_owned(), Value::Char("REFUSED".into()))];
        db.set_setting("DATABASE.HOLD", &given[0].1).unwrap();
        Held::new(db.clone(), Some(file), &given).retake();
        assert_eq!(value(&db, "DATABASE.HOLD"), "REFUSED", "--set wins");
        retake_all(&Holds::default());
    }

    /// Verifies: [DESIGN] RULES.md D3054. A reload takes BACKUP.TARGETS from
    /// the file as it is, as it takes the hold. A line taken out puts it
    /// back to empty, allowing every target, and a value `--set` gave stays
    /// whatever the file says.
    #[test]
    fn a_reload_takes_the_targets_of_backups_from_the_file() {
        let scratch = Scratch::new("turboreld-held-targets");
        let file = scratch.path("turboreld.toml");
        let db = Database::new();
        let held = Held::new(db.clone(), Some(file.clone()), &[]);
        std::fs::write(&file, "[BACKUP]\nTARGETS = 'memory:kept; dir:/backups'\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "BACKUP.TARGETS"), "memory:kept; dir:/backups");
        std::fs::write(&file, "").unwrap();
        held.retake();
        assert_eq!(value(&db, "BACKUP.TARGETS"), "", "every target allowed again");
        let given = [("backup.targets".to_owned(), Value::Char("memory:given".into()))];
        db.set_setting("BACKUP.TARGETS", &given[0].1).unwrap();
        std::fs::write(&file, "[BACKUP]\nTARGETS = 'memory:kept'\n").unwrap();
        Held::new(db.clone(), Some(file), &given).retake();
        assert_eq!(value(&db, "BACKUP.TARGETS"), "memory:given", "--set wins");
    }

    /// Verifies: [DESIGN] RULES.md D3007. A reload takes STORAGE.MAX_BYTES
    /// and SERVER.TLS_CLIENT_CA from the file as it is, as it takes the
    /// hold. A line taken out puts the node's limit back to its default,
    /// and leaves the logged client CA as it is, as a start would. A value
    /// `--set` gave stays whatever the file says. MC/DC of a setting put
    /// back as the file no longer names it, a node's (put back) and a
    /// logged one (kept).
    #[test]
    fn a_reload_takes_the_operators_settings_from_the_file() {
        let scratch = Scratch::new("turboreld-held-operator");
        let file = scratch.path("turboreld.toml");
        let db = Database::new();
        turborel_server::settings::declare(&db).unwrap();
        let held = Held::new(db.clone(), Some(file.clone()), &[]);
        std::fs::write(&file, "[STORAGE]\nMAX_BYTES = 1000000000\n[SERVER]\nTLS_CLIENT_CA = 'ca.pem'\n").unwrap();
        held.retake();
        let both = |of: &Database| (value(of, "STORAGE.MAX_BYTES"), value(of, "SERVER.TLS_CLIENT_CA"));
        assert_eq!(both(&db), ("1000000000".into(), "ca.pem".into()));
        std::fs::write(&file, "").unwrap();
        held.retake();
        assert_eq!(both(&db), ("0".into(), "ca.pem".into()), "the node's limit put back, the logged authorities kept");
        std::fs::write(&file, "[SERVER]\nTLS_CLIENT_CA = ''\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "SERVER.TLS_CLIENT_CA"), "", "emptied as the file says");
        let given = [("storage.max_bytes".to_owned(), Value::Exact(turborel::value::Decimal::new(2_000_000_000, 0)))];
        db.set_setting("STORAGE.MAX_BYTES", &given[0].1).unwrap();
        std::fs::write(&file, "[STORAGE]\nMAX_BYTES = 1000000000\n").unwrap();
        Held::new(db.clone(), Some(file), &given).retake();
        assert_eq!(value(&db, "STORAGE.MAX_BYTES"), "2000000000", "--set wins");
    }

    /// A log storage giving one log kept in memory, as a replica's driver
    /// or a follower's node gives its own.
    struct Given(Arc<turborel::log::MemoryLog>);

    impl turborel::db::LogStorage for Given {
        fn name(&self) -> &'static str {
            "given"
        }
        fn open(&self, _place: &turborel::db::StorePlace<'_>) -> turborel::error::Result<Option<turborel::db::OpenedLog>> {
            let given = Arc::clone(&self.0);
            let log: Arc<dyn turborel::log::Log> = given;
            Ok(Some(turborel::db::OpenedLog { log, cut: 0_u64 }))
        }
        fn exists(&self, _place: &turborel::db::StorePlace<'_>) -> turborel::error::Result<bool> {
            Ok(false)
        }
        fn create(&self, _place: &turborel::db::StorePlace<'_>) -> turborel::error::Result<Arc<dyn turborel::log::Log>> {
            let given = Arc::clone(&self.0);
            let log: Arc<dyn turborel::log::Log> = given;
            Ok(log)
        }
    }

    /// The failures told, as text.
    #[derive(Clone, Default)]
    struct Failures(Arc<Mutex<Vec<String>>>);

    impl turborel::diagnostics::Diagnostics for Failures {
        fn event(&self, event: &Event) {
            if let Event::Failed(e) = event {
                self.0.lock().unwrap().push(e.to_string());
            }
        }
    }

    /// Verifies: [DESIGN] RULES.md D3007, D3322, D4070. A reload on a
    /// database its group holds, as a backup's or a follower's follows a
    /// log another writes, leaves SERVER.TLS_CLIENT_CA, the database's, as
    /// the log holds it and tells no failure, as a start leaves it. It
    /// still takes STORAGE.MAX_BYTES, the node's, from the file. MC/DC of a
    /// setting retaken while the group holds the database, the database's
    /// (kept) and the node's (taken). Regression test (R-TEST-7). A reload
    /// set the database's there, refused with SQLCODE -917 and told on the
    /// sink at every SIGHUP.
    #[test]
    fn a_reload_leaves_a_followers_database_settings_to_its_log() {
        let scratch = Scratch::new("turboreld-held-following");
        let file = scratch.path("turboreld.toml");
        let (db, failures) = (Database::new(), Failures::default());
        turborel_server::settings::declare(&db).unwrap();
        db.set_diagnostics(Box::new(failures.clone())).unwrap();
        db.set_log_storage(Box::new(Given(Arc::new(turborel::log::MemoryLog::new())))).unwrap();
        let fs: Arc<dyn turborel::disk::io::FileSystem> = Arc::new(turborel::disk::memory::MemoryFileSystem::new());
        db.open_following(&fs, std::path::Path::new("/db"), &turborel::db::OpenOptions::default()).unwrap();
        assert!(db.held_by_its_group().unwrap(), "a database following is held");
        std::fs::write(&file, "[STORAGE]\nMAX_BYTES = 1000000000\n[SERVER]\nTLS_CLIENT_CA = 'ca.pem'\n").unwrap();
        Held::new(db.clone(), Some(file), &[]).retake();
        let both = (value(&db, "STORAGE.MAX_BYTES"), value(&db, "SERVER.TLS_CLIENT_CA"));
        assert_eq!(both, ("1000000000".into(), String::new()), "the node's taken, the database's left to the log");
        assert_eq!(*failures.0.lock().unwrap(), Vec::<String>::new(), "nothing refused");
    }

    /// Verifies: [EXTENSION] RULES.md D3763. A reload takes a page node's
    /// CLUSTER.RANGE_STORES from the file as it is, and a line taken out
    /// puts it back to empty, which the page node then takes as it takes
    /// any change, refusing one that would move a range placed.
    #[test]
    fn a_reload_takes_the_stores_of_ranges_from_the_file() {
        let scratch = Scratch::new("turboreld-held-range-stores");
        let file = scratch.path("turboreld.toml");
        let db = Database::new();
        turborel_server::settings::declare_replication(&db).unwrap();
        let held = Held::new(db.clone(), Some(file.clone()), &[]);
        std::fs::write(&file, "[CLUSTER]\nRANGE_STORES = '3=dir:/mnt/c'\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "CLUSTER.RANGE_STORES"), "3=dir:/mnt/c");
        std::fs::write(&file, "").unwrap();
        held.retake();
        assert_eq!(value(&db, "CLUSTER.RANGE_STORES"), "", "put back as the file no longer names it");
    }

    /// Verifies: [EXTENSION] RULES.md D3602, D3608, D3980, D3981. A reload
    /// takes a seed setting, and CLUSTER.DROP_RANGES, only as its line
    /// changes from the file read before. A file naming the seed and the
    /// drop the node started with sets neither once the page node has
    /// emptied them, so no range made new later is seeded from the backup
    /// or dropped, and leaves a seed set by SQL as it is. A line changed is
    /// taken, the target CLUSTER.SEED_UNTIL_POINT and the drop among them,
    /// and a line taken out puts its setting back to empty. MC/DC of a
    /// setting taken as the file names it: a seed's or drop's line
    /// unchanged (kept), one changed (taken), and another setting's line
    /// unchanged (taken). Regression test (R-TEST-7). Every reload set the
    /// file's seed and drop again, and the seed's target was not taken at
    /// all.
    #[test]
    fn a_reload_takes_a_seed_only_as_its_line_changes() {
        let scratch = Scratch::new("turboreld-held-seed");
        let file = scratch.path("turboreld.toml");
        let db = Database::new();
        turborel_server::settings::declare_replication(&db).unwrap();
        std::fs::write(&file, "[CLUSTER]\nRANGES = '1'\nSEED_BACKUP = 'dir:/b'\nDROP_RANGES = '2'\n").unwrap();
        db.set_setting("CLUSTER.SEED_BACKUP", &Value::Char("dir:/b".into())).unwrap();
        db.set_setting("CLUSTER.DROP_RANGES", &Value::Char("2".into())).unwrap();
        let held = Held::new(db.clone(), Some(file.clone()), &[]);
        db.reset_setting("CLUSTER.SEED_BACKUP").unwrap();
        db.reset_setting("CLUSTER.DROP_RANGES").unwrap();
        db.set_setting("CLUSTER.RANGES", &Value::Char("2".into())).unwrap();
        held.retake();
        assert_eq!(value(&db, "CLUSTER.SEED_BACKUP"), "", "the seed emptied stays so");
        assert_eq!(value(&db, "CLUSTER.DROP_RANGES"), "", "the drop emptied stays so");
        assert_eq!(value(&db, "CLUSTER.RANGES"), "1", "another setting is taken as the file is");
        db.set_setting("CLUSTER.SEED_BACKUP", &Value::Char("dir:/sql".into())).unwrap();
        held.retake();
        assert_eq!(value(&db, "CLUSTER.SEED_BACKUP"), "dir:/sql", "a seed set by SQL stays");
        std::fs::write(&file, "[CLUSTER]\nRANGES = '1'\nSEED_BACKUP = 'dir:/c'\nSEED_UNTIL_POINT = 'FIVE'\nDROP_RANGES = '3'\n").unwrap();
        held.retake();
        assert_eq!((value(&db, "CLUSTER.SEED_BACKUP"), value(&db, "CLUSTER.SEED_UNTIL_POINT")), ("dir:/c".into(), "FIVE".into()));
        assert_eq!(value(&db, "CLUSTER.DROP_RANGES"), "3", "a drop's line changed is taken");
        std::fs::write(&file, "[CLUSTER]\nRANGES = '1'\nSEED_BACKUP = 'dir:/c'\n").unwrap();
        held.retake();
        assert_eq!(value(&db, "CLUSTER.SEED_UNTIL_POINT"), "", "a line taken out");
        assert_eq!(value(&db, "CLUSTER.SEED_BACKUP"), "dir:/c");
    }
}
