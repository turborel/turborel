//! Diagnostics (RULES.md D40). These are the events a database gives the
//! sink it is given, of its life and of the failures an operator must know
//! of.

use turborel::db::{Database, OpenOptions, Opened};
use turborel::diagnostics::{Event, Extension, Level};
use turborel::error::Code;
use turborel::index::BTreeMethod;
use turborel::settings::{Definition, Effect, Kind, SeenBy};
use turborel::value::{Decimal, Value};

use crate::common::{Kept, RunLength, Scramble, Scratch, arm, gated, locked, os};

/// Verifies: [DESIGN] RULES.md D40, D57. A setting read as what reads it
/// starts, given before the database opens, is set again over its
/// definitions' as it opens, but its change is told once, as it was given.
#[test]
fn a_setting_given_before_opening_is_told_once() {
    let scratch = Scratch::new("diagnostics-once");
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    let host = Definition {
        name: "LISTENER.HOST".into(),
        kind: Kind::Text { max: 64 },
        default: Value::Char("localhost".into()),
        per_session: false,
        node: true,
        effect: Effect::Start,
        doc: "Where a listener listens.".into(),
        seen_by: SeenBy::Everyone,
    };
    db.declare_setting(host).unwrap();
    db.set_setting("LISTENER.HOST", &Value::Char("0.0.0.0".into())).unwrap();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    let told = kept.taken().into_iter().filter(|(_, e)| e.starts_with("SettingChanged")).count();
    assert_eq!(told, 1);
    let Value::Char(host) = db.setting("LISTENER.HOST").unwrap() else { panic!("a character string") };
    assert_eq!(host.to_string(), "0.0.0.0");
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D40, D57. A setting set to the value it has
/// is set again untold, as a replica's presented files are once it serves,
/// and one set to another value is told each time. MC/DC of the told
/// change, the value before against the value after, the same (untold)
/// and another (told).
#[test]
fn a_setting_set_to_the_value_it_has_is_not_told() {
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    let told = || kept.taken().into_iter().filter(|(_, e)| e.starts_with("SettingChanged")).count();
    db.set_setting("LOCKS.WAIT", &Value::Char("ON".into())).unwrap();
    db.set_setting("LOCKS.WAIT", &Value::Char("ON".into())).unwrap();
    assert_eq!(told(), 1, "the same value again");
    db.set_setting("LOCKS.WAIT", &Value::Char("OFF".into())).unwrap();
    db.set_setting("LOCKS.WAIT", &Value::Char("ON".into())).unwrap();
    assert_eq!(told(), 2, "OFF, then ON again, each a change");
}

/// Verifies: [DESIGN] RULES.md D40, `Diagnostics`. A database kept in a
/// directory tells its sink it was created, of each checkpoint taken, of a
/// setting changed and a plug-in registered, that it closed, and, opened
/// again, that it was reopened; a statement's own failure, a syntax error
/// or a broken constraint, is no event; the commit leaves its table
/// awaiting collection, which starts the maintenance thread (RULES.md
/// D55, D920).
#[test]
fn a_database_tells_its_sink_of_its_life() {
    let scratch = Scratch::new("diagnostics");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    assert_eq!(db.open_files(&os(), &dir, &OpenOptions::default()).unwrap(), Opened::Created);
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    assert_eq!(s.run("INSERT INTO T VALUES (1)").err().map(|e| e.code), Some(Code::Constraint));
    assert_eq!(s.run("SELEC K FROM T").err().map(|e| e.code), Some(Code::Syntax));
    s.commit().unwrap();
    db.checkpoint().unwrap();
    db.set_setting("LOCKS.WAIT", &Value::Char("ON".into())).unwrap();
    db.register_index_method(Box::new(BTreeMethod::in_memory())).unwrap();
    drop(s);
    db.close().unwrap();
    let info = |e: &str| (Level::Info, e.to_owned());
    let registered = |kind, name: &str| info(&format!("{:?}", Event::Registered { kind, name: name.into() }));
    assert_eq!(
        kept.taken().into_iter().map(untimed).collect::<Vec<_>>(),
        vec![
            // Opening registers the engines and methods that keep their data in the directory.
            registered(Extension::Engine, "columnstore"),
            registered(Extension::Engine, "rowstore"),
            registered(Extension::IndexMethod, "btree"),
            registered(Extension::IndexMethod, "hash"),
            registered(Extension::IndexMethod, "xml_path"),
            registered(Extension::IndexMethod, "xml_value"),
            registered(Extension::IndexMethod, "xml_property"),
            registered(Extension::IndexMethod, "xml_primary"),
            registered(Extension::IndexMethod, "rtree"),
            registered(Extension::IndexMethod, "json"),
            registered(Extension::IndexMethod, "adjacency"),
            registered(Extension::IndexMethod, "labels"),
            registered(Extension::IndexMethod, "reachability"),
            registered(Extension::IndexMethod, "diskann"),
            registered(Extension::IndexMethod, "hnsw"),
            registered(Extension::IndexMethod, "ivf"),
            registered(Extension::IndexMethod, "inverted"),
            registered(Extension::IndexMethod, "hybrid"),
            registered(Extension::IndexMethod, "fulltext"),
            info("Opened(Created)"),
            // The commit leaves T awaiting collection, so it asks for the
            // maintenance job, whose thread is started to run its pass a
            // second later (RULES.md D920), and stopped by the close. It
            // logged a row, so the checkpoint job's thread is started too,
            // to look again as CHECKPOINT.AFTER_MS ends (RULES.md D3960).
            info("Thread { label: \"turborel-maintenance\", change: Started }"),
            info("Thread { label: \"turborel-checkpoint\", change: Started }"),
            info("CheckpointTaken { taken: 1 }"),
            info("SettingChanged { name: \"LOCKS.WAIT\", value: Some(Char(\"ON\")) }"),
            registered(Extension::IndexMethod, "btree"),
            info("Thread { label: \"turborel-checkpoint\", change: Stopped }"),
            info("Thread { label: \"turborel-maintenance\", change: Stopped }"),
            info("Closed"),
        ]
    );
    let again = Database::new();
    again.set_diagnostics(Box::new(kept.clone())).unwrap();
    again.open_files(&os(), &dir, &OpenOptions::default()).unwrap();
    let reopened = kept.taken();
    assert_eq!(reopened.last(), Some(&info("Opened(Reopened)")), "{reopened:?}");
}

/// Verifies: [DESIGN] RULES.md D810. A checkpoint tells what it took. It
/// tells the pages the rows of a table written since the last one were
/// written to, and a whole no shorter than the steps it names. One with
/// nothing changed since writes none, the maintenance due done before.
#[test]
fn a_checkpoint_tells_what_it_took() {
    let scratch = Scratch::new("diagnostics-took");
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    // The maintenance the commit asked for done first, or the job may
    // write a page of it between the two checkpoints.
    db.maintain().unwrap();
    let took = |kept: &Kept| {
        db.checkpoint().unwrap();
        kept.events().into_iter().find_map(|e| if let Event::CheckpointTaken { took, .. } = e { Some(took) } else { None }).unwrap()
    };
    let first = took(&kept);
    assert!(first.pages > 0, "{first:?}");
    assert!(first.micros >= first.shut_micros + first.sync_micros + first.finish_micros, "{first:?}");
    assert_eq!(took(&kept).pages, 0, "nothing changed since");
}

/// `event` with what a checkpoint took left out, which varies run to run
/// (RULES.md D810).
fn untimed((level, event): (Level, String)) -> (Level, String) {
    match event.split_once(", took: ") {
        Some((taken, _)) if event.starts_with("CheckpointTaken {") => (level, format!("{taken} }}")),
        _ => (level, event),
    }
}

/// Verifies: [DESIGN] RULES.md D40, `Event::of`. A failure of the
/// database's making, here a memory reservation the budget refuses, is a
/// warning given to the sink, with the error the statement returns; and
/// the error keeps its message plain, its citation apart (RULES.md R-ERR-2).
#[test]
fn failures_an_operator_must_know_of_are_events() {
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.set_setting("MEMORY.BUDGET_BYTES", &Value::Exact(Decimal::new(1 << 20, 0))).unwrap();
    kept.taken();
    let refused = db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap_err();
    assert_eq!(refused.code, Code::Resources);
    assert!(!refused.msg.starts_with('['), "{}", refused.msg);
    db.session("A").run("SELECT K FROM NOWHERE").unwrap_err();
    let events = kept.taken();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, Level::Warning);
    assert!(events[0].1.contains("Resources"), "{events:?}");
}

/// Verifies: [DESIGN] RULES.md D36, D40. DIAGNOSTICS.LEVEL says the least
/// level told. INFO, the default, tells every event. WARNING tells warnings
/// and errors, and ERROR errors alone. Its words are taken in any case, and
/// others are refused. What a program tells (`Database::tell`), a server's
/// own events, is filtered alike. The owner sets it in SQL, as the
/// Operator's Guide shows.
#[test]
fn events_below_the_level_are_not_told() {
    let kept = Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    let (info, warning) = (Event::Listening { addresses: vec![] }, Event::StopHurried { sessions: 1 });
    let error = Event::AcceptFailed { failures: 1, message: "no file descriptor left".into() };
    let levels = |kept: &Kept| kept.taken().into_iter().map(|(level, _)| level).collect::<Vec<_>>();
    let set = |word: &str| db.set_setting("DIAGNOSTICS.LEVEL", &Value::Char(word.into()));
    for (word, told) in [
        ("INFO", vec![Level::Info, Level::Warning, Level::Error]),
        ("warning", vec![Level::Warning, Level::Error]),
        ("ERROR", vec![Level::Error]),
    ] {
        set(word).unwrap();
        kept.taken();
        for e in [&info, &warning, &error] {
            db.tell(e);
        }
        assert_eq!(levels(&kept), told, "{word}");
    }
    assert_eq!(set("DEBUG").err().map(|e| e.code), Some(Code::Api));
    set("INFO").unwrap();
    assert_eq!(levels(&kept), [Level::Info], "the change told, at INFO");
    // As the Operator's Guide sets it, by the database's owner.
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    db.session("ANN").run("SET DATABASE DIAGNOSTICS.LEVEL = 'WARNING'").unwrap();
    kept.taken();
    db.tell(&info);
    assert_eq!(levels(&kept), Vec::<Level>::new());
}

/// The slow statements `kept` heard of since last asked, each as who ran
/// it and its text.
fn slow(kept: &Kept) -> Vec<String> {
    let events = kept.taken().into_iter().filter(|(_, e)| e.starts_with("SlowStatement"));
    events
        .map(|(level, e)| {
            assert_eq!(level, Level::Warning);
            e
        })
        .collect()
}

/// Verifies: [DESIGN] RULES.md D40. A statement whose work takes
/// DIAGNOSTICS.SLOW_STATEMENT_MS or longer, here waiting for a lock, is told to
/// the sink as slow, with who ran it and its text, failed or not; one
/// quicker is not, nor any while the setting is 0.
#[test]
fn a_slow_statement_is_told() {
    let (db, holder) = locked();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    let waiter = db.session("X");
    waiter.run("SET LOCKS.TIMEOUT_MS = 40").unwrap();
    assert_eq!(waiter.run("INSERT INTO L VALUES (2)").unwrap_err().code, Code::Conflict, "waited, then refused");
    assert_eq!(slow(&kept), Vec::<String>::new(), "none while the setting is 0");
    db.set_setting("DIAGNOSTICS.SLOW_STATEMENT_MS", &Value::Exact(Decimal::new(20, 0))).unwrap();
    assert_eq!(waiter.run("INSERT INTO L VALUES (2)").unwrap_err().code, Code::Conflict);
    waiter.run("SET LOCKS.TIMEOUT_MS = 0").unwrap();
    let told = slow(&kept);
    assert_eq!(told.len(), 1, "the wait, not the SET: {told:?}");
    assert!(told[0].contains(r#"user: "X""#) && told[0].contains("INSERT INTO L VALUES (2)"), "{told:?}");
    holder.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D56, D48. While anything of the database is
/// encrypted, a slow statement is told by who ran it and its time alone,
/// its text left out, so no value meant for an encrypted table reaches a
/// log in the clear.
#[test]
fn a_slow_statement_of_an_encrypted_database_is_told_without_its_text() {
    let (db, holder) = locked();
    db.register_encoding(Box::new(Scramble)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE SECRET (V CHARACTER(10)) WITH (ENCODINGS = 'test scramble')").unwrap();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.set_setting("DIAGNOSTICS.SLOW_STATEMENT_MS", &Value::Exact(Decimal::new(20, 0))).unwrap();
    let waiter = db.session("X");
    waiter.run("SET LOCKS.TIMEOUT_MS = 40").unwrap();
    assert_eq!(waiter.run("INSERT INTO L VALUES (2)").unwrap_err().code, Code::Conflict, "waited, then refused");
    let told = slow(&kept);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(r#"user: "X""#) && told[0].contains("statement: None"), "{told:?}");
    holder.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1043. A slow statement is told with its
/// text while the spill areas pass through a compression alone, nothing
/// of the database encrypted, and without it once they are encrypted.
#[test]
fn a_slow_statement_is_told_with_its_text_while_spills_are_only_compressed() {
    let (db, holder) = locked();
    db.register_encoding(Box::new(RunLength)).unwrap();
    db.register_encoding(Box::new(Scramble)).unwrap();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.set_setting("DIAGNOSTICS.SLOW_STATEMENT_MS", &Value::Exact(Decimal::new(20, 0))).unwrap();
    let waiter = db.session("X");
    waiter.run("SET LOCKS.TIMEOUT_MS = 40").unwrap();
    for (encodings, text) in [("test run-length", "INSERT INTO L VALUES (2)"), ("test scramble", "statement: None")] {
        db.set_setting("SPILL.ENCODINGS", &Value::Char(encodings.into())).unwrap();
        kept.taken();
        assert_eq!(waiter.run("INSERT INTO L VALUES (2)").unwrap_err().code, Code::Conflict, "waited, then refused");
        let told = slow(&kept);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains(r#"user: "X""#) && told[0].contains(text), "{encodings}: {told:?}");
    }
    holder.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D40. A cursor's work, its opening and its
/// fetches, is timed. One whose fetch reads long is told as slow when it is
/// done with. The time between its fetches is its client's, and is not
/// counted.
#[test]
fn a_cursor_is_timed_by_its_work() {
    let (db, gate, heard, go) = gated();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.set_setting("DIAGNOSTICS.SLOW_STATEMENT_MS", &Value::Exact(Decimal::new(20, 0))).unwrap();
    let s = db.session("X");
    let mut idle = s.open_cursor("SELECT K FROM G").unwrap();
    assert!(idle.fetch().unwrap().is_some());
    std::thread::sleep(std::time::Duration::from_millis(40));
    while idle.fetch().unwrap().is_some() {}
    drop(idle);
    assert_eq!(slow(&kept), Vec::<String>::new(), "its client's time");
    arm(&gate);
    let stalling = std::thread::spawn(move || {
        heard.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(40));
        go.send(()).unwrap();
    });
    let mut reading = s.open_cursor("SELECT K FROM G").unwrap();
    while reading.fetch().unwrap().is_some() {}
    stalling.join().unwrap();
    assert_eq!(slow(&kept), Vec::<String>::new(), "told when done with");
    drop(reading);
    let told = slow(&kept);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("SELECT K FROM G"), "{told:?}");
}

/// Verifies: [DESIGN] RULES.md D40, D56. A log segment that cannot be begun
/// is told to the database's sink, as an error, while the statements that
/// append to the log go on; the sink the database has as it fails, set
/// after it opened.
#[test]
fn a_failed_rotation_of_the_log_is_told() {
    let scratch = Scratch::new("diagnostics-rotation");
    let (fs, faults) = crate::faults::FaultyFs::with_faults();
    let db = Database::new();
    db.set_setting("LOG.SEGMENT_BYTES", &Value::Exact(Decimal::new(4096, 0))).unwrap();
    db.open_files(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, S CHARACTER(200))").unwrap();
    // A rule's `/` matches Windows' `\` too (`FaultyFs`).
    faults.inject(crate::faults::Rule::fail(crate::faults::Op::Open).on("log/segment-"));
    let a = db.session("A");
    for k in 0..100 {
        a.run(&format!("INSERT INTO T VALUES ({k}, 'row {k}')")).unwrap();
        a.commit().unwrap();
    }
    faults.clear();
    let told: Vec<(Level, String)> = kept.taken().into_iter().filter(|(_, e)| e.contains("could not begin a segment")).collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, Level::Error);
    assert_eq!(crate::common::count(&a, "SELECT K FROM T"), 100);
}

/// A database in `scratch` over `fs`, its checkpoints run by the program
/// (JOBS.POLICY MANUAL), one due after each row change; schema A's table
/// T; and a sink keeping its events.
fn overdue_after_one(scratch: &Scratch, fs: &std::sync::Arc<dyn turborel::disk::io::FileSystem>) -> (Database, Kept) {
    let db = Database::new();
    db.open_files(fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(1, 0))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    (db, kept)
}

/// The events of checkpoints overdue `kept` has, with their levels.
fn overdue(kept: &Kept) -> Vec<(Level, String)> {
    kept.taken().into_iter().filter(|(_, e)| e.starts_with("CheckpointOverdue")).collect()
}

/// Verifies: [DESIGN] RULES.md D25, D40, D55. With no checkpoint taken,
/// the log grown past `OVERDUE` times CHECKPOINT.AFTER_CHANGES is told as
/// a warning, as a transaction ends, with the job policy that leaves them
/// to the program; and told at most once a minute.
#[test]
fn checkpoints_not_taken_are_told_overdue() {
    let scratch = Scratch::new("diagnostics-overdue-policy");
    let (db, kept) = overdue_after_one(&scratch, &os());
    let a = db.session("A");
    let below = turborel::db::OVERDUE - 1;
    a.run(&format!("INSERT INTO T SELECT * FROM (VALUES {}) AS V (K)", vec!["(1)"; usize::try_from(below).unwrap()].join(", "))).unwrap();
    a.commit().unwrap();
    assert_eq!(overdue(&kept), vec![], "not yet");
    a.run("INSERT INTO T VALUES (2)").unwrap();
    a.commit().unwrap();
    let told = overdue(&kept);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, Level::Warning);
    assert!(told[0].1.contains(&format!("changes: {}", turborel::db::OVERDUE)) && told[0].1.contains("NotTaken(Manual)"), "{told:?}");
    a.run("INSERT INTO T VALUES (3)").unwrap();
    a.commit().unwrap();
    assert_eq!(overdue(&kept), vec![], "once a minute");
}

/// Verifies: [DESIGN] RULES.md D25, D36, D40. How many times what makes a
/// checkpoint due the log grows to before it is told overdue is the
/// setting CHECKPOINT.OVERDUE_FACTOR, by default `OVERDUE`: set to 2, it
/// is told after two changes, not one.
#[test]
fn the_overdue_factor_is_a_setting() {
    let scratch = Scratch::new("diagnostics-overdue-factor");
    let (db, kept) = overdue_after_one(&scratch, &os());
    assert_eq!(db.setting("CHECKPOINT.OVERDUE_FACTOR").unwrap().to_string(), turborel::db::OVERDUE.to_string());
    db.set_setting("CHECKPOINT.OVERDUE_FACTOR", &Value::Exact(Decimal::new(2, 0))).unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1)").unwrap();
    a.commit().unwrap();
    assert_eq!(overdue(&kept), vec![], "not yet");
    a.run("INSERT INTO T VALUES (2)").unwrap();
    a.commit().unwrap();
    let told = overdue(&kept);
    assert!(told.len() == 1 && told[0].1.contains("changes: 2"), "{told:?}");
}

/// Verifies: [DESIGN] RULES.md D25, D40. Checkpoints refused, each failing,
/// are told overdue with the failure that refuses them.
#[test]
fn checkpoints_refused_are_told_overdue_with_why() {
    let scratch = Scratch::new("diagnostics-overdue-refused");
    let (fs, faults) = crate::faults::FaultyFs::with_faults();
    let (db, kept) = overdue_after_one(&scratch, &fs);
    faults.inject(crate::faults::Rule::fail(crate::faults::Op::Write).on("catalog"));
    let a = db.session("A");
    for k in 0..turborel::db::OVERDUE {
        a.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
        a.commit().unwrap();
        assert_eq!(db.run_due().err().map(|e| e.code), Some(Code::Io));
    }
    faults.clear();
    let told = overdue(&kept);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].1.contains("Refused") && told[0].1.contains("injected"), "{told:?}");
}

/// Verifies: [DESIGN] RULES.md D25, D40. Checkpoints taken while an open
/// transaction keeps the log from its first record are told overdue,
/// naming the transaction by how long ago it logged it, once the log
/// keeps `OVERDUE` times CHECKPOINT.AFTER_CHANGES.
#[test]
fn a_transaction_keeping_the_log_is_told() {
    let scratch = Scratch::new("diagnostics-overdue-transaction");
    let (db, kept) = overdue_after_one(&scratch, &os());
    let idle = db.session("A");
    idle.run("INSERT INTO T VALUES (0)").unwrap();
    // Written, as a checkpoint writes it, it keeps the log (RULES.md D470).
    db.write_held().unwrap();
    let a = db.session("A");
    for k in 1..turborel::db::OVERDUE {
        a.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
        a.commit().unwrap();
        db.run_due().unwrap();
    }
    let told = overdue(&kept);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].1.contains("Transaction("), "{told:?}");
    idle.rollback().unwrap();
}
