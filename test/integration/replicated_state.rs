//! Replicated state (RULES.md D57). All of a database's durable state is
//! in its log, its catalog, or the durable files its file manager knows.
//! Every kind of log record, listed in `record::KINDS`, is written by a
//! statement, and recovery, which is the database's replay of its log,
//! makes again from it what the statement did. A database crashed after
//! the statement and recovered holds the same rows, index entries and
//! Information Schema as before the crash. Every durable file the file
//! manager registers is in the database's export manifest, or carried by
//! the log or the catalog. The standby seam's tests are `standby.rs`.

use std::path::{Path, PathBuf};

use turborel::db::{Database, OpenOptions, Opened, SignIn, UserLimits};
use turborel::error::Code;
use turborel::files::FileOwner;
use turborel::index::BTreeMethod;
use turborel::log::record::{KINDS, REPLICATED, Record};
use turborel::log::{FileLog, FileLogOptions, Log, Lsn};
use turborel::params::Load;
use turborel::span::{Bounds, Interval};
use turborel::value::Value;
use turborel::value::lob::Lob;

use crate::common::{Scratch, after_crash, contents, exec, number, os, rows};
use crate::file_manager::keeping;
use crate::table_settings::{Calls, Noted};

/// Transactions with branches on other ranges, whose prepared branches
/// and decisions are state the log carries (RULES.md D3777), nested here
/// so the binary's module list keeps its length.
mod branches;

/// The users whose sessions the state is read through, the schemas'
/// owners, and the database's owner, once set, who alone sees USERS.
const READERS: [&str; 3] = ["APP", "B", "U"];

/// The database in `dir`, with the index method "noted", which declares
/// options, and no checkpoint but those asked for, so recovery reads the
/// log from its start.
fn open(dir: &Path) -> (Database, Opened) {
    let db = Database::new();
    db.register_index_method(Box::new(Noted(BTreeMethod::in_memory(), Calls::default()))).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    (db, opened)
}

/// Schema APP holds T, with a UNIQUE key, a B-link index and one of "noted", 10
/// rows committed.
fn base(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHAR(10))").unwrap();
    db.create_index("T_V", "APP.T", &["V"], "btree").unwrap();
    let s = db.session("APP");
    exec(&s, "CREATE INDEX T_N ON T (K) USING NOTED WITH (FILL = 60)").unwrap();
    for k in 0..10 {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'v{k}')")).unwrap();
    }
    s.commit().unwrap();
}

/// Runs each of `statements` in a session of APP, committing after each.
pub(crate) fn committed(db: &Database, statements: &[&str]) {
    let s = db.session("APP");
    for sql in statements {
        exec(&s, sql).unwrap();
        s.commit().unwrap();
    }
}

/// A kind of record, and what writes one, on a database of `base`.
struct Writer {
    kind: u8,
    run: fn(&Database),
}

/// For every kind of record, a statement that writes it. Records that are
/// not synced as written (an abort record) are followed by a commit, whose
/// sync makes them durable.
const WRITERS: [Writer; 37] = [
    Writer { kind: 1, run: |db| committed(db, &["INSERT INTO T VALUES (100, 'new')"]) },
    Writer { kind: 2, run: |db| committed(db, &["UPDATE T SET V = 'changed' WHERE K = 1"]) },
    Writer { kind: 3, run: |db| committed(db, &["DELETE FROM T WHERE K = 2"]) },
    Writer { kind: 4, run: |db| committed(db, &["INSERT INTO T VALUES (101, 'one')"]) },
    Writer {
        kind: 5,
        run: |db| {
            let s = db.session("APP");
            s.run("INSERT INTO T VALUES (102, 'gone')").unwrap();
            // Written, so its rollback is logged (RULES.md D470).
            db.write_held().unwrap();
            s.rollback().unwrap();
            committed(db, &["INSERT INTO T VALUES (103, 'after')"]);
        },
    },
    Writer {
        kind: 6,
        run: |db| {
            db.schema("CREATE SCHEMA AUTHORIZATION B CREATE TABLE S (K INTEGER)").unwrap();
        },
    },
    Writer { kind: 7, run: |db| db.create_index("T_K", "APP.T", &["K"], "hash").unwrap() },
    Writer {
        kind: 8,
        run: |db| {
            let s = db.session("APP");
            s.run("INSERT INTO T VALUES (104, 'kept')").unwrap();
            // Changes rolled back to a savepoint, written first, are logged
            // undone (RULES.md D470).
            s.run("SAVEPOINT P").unwrap();
            s.run("INSERT INTO T VALUES (105, 'undone')").unwrap();
            db.write_held().unwrap();
            s.run("ROLLBACK TO SAVEPOINT P").unwrap();
            s.commit().unwrap();
        },
    },
    Writer { kind: 9, run: |db| db.checkpoint().unwrap() },
    Writer { kind: 10, run: |db| committed(db, &["DROP INDEX T_N"]) },
    Writer { kind: 11, run: |db| committed(db, &["CREATE TABLE U (K INTEGER)", "DROP TABLE U CASCADE"]) },
    Writer { kind: 12, run: |db| committed(db, &["ALTER TABLE T ADD COLUMN W INTEGER DEFAULT 7"]) },
    Writer { kind: 13, run: |db| db.set_setting("OPTIMIZER.MAX_PASSES", &number(3)).unwrap() },
    Writer { kind: 14, run: |db| committed(db, &["ALTER INDEX T_N SET (FILL = 40)"]) },
    Writer {
        kind: 15,
        run: |db| {
            // Versions a reader may still see, awaiting collection as the
            // checkpoint is taken, so their index entries are logged.
            let reader = db.session("APP");
            let before = rows(&reader, "SELECT V FROM T WHERE K < 5").unwrap();
            assert!(!before.is_empty() && before.iter().all(|v| v.trim_end() != "later"), "a snapshot, held open: {before:?}");
            committed(db, &["UPDATE T SET V = 'later' WHERE K < 5"]);
            db.checkpoint().unwrap();
            let after = rows(&reader, "SELECT V FROM T WHERE K < 5").unwrap();
            assert!(after.len() == before.len() && after.iter().all(|v| v.trim_end() == "later"), "committed since: {after:?}");
            reader.commit().unwrap();
        },
    },
    Writer { kind: 16, run: |db| db.create_user("U", b"verifier").unwrap() },
    Writer {
        kind: 17,
        run: |db| {
            db.create_user("U", b"verifier").unwrap();
            db.set_owner("U").unwrap();
        },
    },
    Writer { kind: 18, run: |db| committed(db, &["CREATE VIEW W AS SELECT K FROM T", "GRANT SELECT ON T TO B"]) },
    Writer {
        kind: 20,
        run: |db| committed(db, &["CREATE SEQUENCE Q START WITH 200", "INSERT INTO T (K, V) VALUES (NEXT VALUE FOR Q, 'drawn')"]),
    },
    Writer {
        kind: 21,
        run: |db| {
            db.create_user("C", b"verifier").unwrap();
            db.allow_role_creator("C", true).unwrap();
        },
    },
    Writer { kind: 22, run: |db| large_object(db, "L") },
    Writer {
        kind: 23,
        run: |db| {
            // A large object a reader may still see, awaiting collection
            // as the checkpoint is taken, so its objects are logged.
            large_object(db, "M");
            let reader = db.session("APP");
            assert_eq!(rows(&reader, "SELECT CHAR_LENGTH(C) FROM M").unwrap(), ["300000"], "a snapshot, held open");
            committed(db, &["UPDATE M SET C = 'short'"]);
            db.checkpoint().unwrap();
            reader.commit().unwrap();
        },
    },
    Writer {
        kind: 24,
        run: |db| {
            committed(db, &["CREATE TABLE S (G ST_GEOMETRY)"]);
            committed(
                db,
                &[
                    "CALL ST_DEFINESRS('GRID', 900001, 'APP', 1, 'GEOGCS[\"grid\",DATUM[\"d\",SPHEROID[\"s\",1,0]],PRIMEM[\"p\",0],UNIT[\"u\",1]]', 'a grid')",
                ],
            );
            committed(db, &["CALL ST_REGISTERGEOMETRYCOLUMN('APP', 'S', 'G', 'GRID')"]);
        },
    },
    Writer { kind: 25, run: |db| db.create_restore_point("BEFORE").map(|_| ()).unwrap() },
    Writer {
        kind: 26,
        run: |db| {
            let rows = [
                "CREATE TABLE BULK (K INTEGER, V CHAR(10))",
                "INSERT INTO BULK VALUES (1, 'a'), (2, 'b')",
                "INSERT INTO BULK SELECT K + 2, V FROM BULK",
            ];
            committed(db, &rows);
        },
    },
    Writer { kind: 27, run: group_loaded },
    Writer {
        kind: 28,
        run: |db| {
            db.create_user("D", b"verifier").unwrap();
            db.set_user_limits("D", UserLimits { connections: Some(2), statements: Some(0), workers: None }).unwrap();
        },
    },
    Writer { kind: 29, run: trained },
    Writer { kind: 30, run: linked },
    Writer {
        kind: 31,
        run: |db| {
            // The owner, the first user made, creates the role.
            db.create_user("E", b"verifier").unwrap();
            committed_as(db, &db.owner().unwrap().unwrap(), "CREATE ROLE R");
            db.set_default_role("E", Some("R")).unwrap();
        },
    },
    Writer {
        kind: 32,
        run: |db| {
            db.create_user("F", b"verifier").unwrap();
            db.set_sign_in("F", SignIn::PasswordOrCertificate, None).unwrap();
        },
    },
    Writer {
        kind: 33,
        run: |db| {
            db.create_user("G", b"verifier").unwrap();
            db.set_protected("G", true).unwrap();
        },
    },
    Writer {
        kind: 34,
        run: |db| {
            db.create_user("H", b"verifier").unwrap();
            db.set_statement_log("H", true).unwrap();
        },
    },
    Writer {
        kind: 35,
        run: |db| {
            db.create_user("I", b"verifier").unwrap();
            db.set_statement_log("I", true).unwrap();
            let s = db.session("I");
            s.run("ROLLBACK").unwrap();
            assert!(s.run("DELETE FROM NOWHERE").is_err(), "refused, and kept");
        },
    },
    // [EXTENSION] RULES.md D3776, D3777. A branch prepared, then committed.
    Writer {
        kind: 37,
        run: |db| {
            let s = db.session("APP");
            s.run("INSERT INTO T (K, V) VALUES (106, 'branch')").unwrap();
            s.prepare_branch(b"branch", 1, &[]).unwrap();
            db.commit_branch(b"branch", 2).unwrap();
        },
    },
    // [EXTENSION] RULES.md D3777. An anchor's decision, learned by its one other range and let go.
    Writer {
        kind: 38,
        run: |db| {
            let s = db.session("APP");
            s.run("INSERT INTO T (K, V) VALUES (107, 'anchor')").unwrap();
            s.prepare_branch(b"anchor", 1, &[2]).unwrap();
            db.commit_branch(b"anchor", 2).unwrap();
            assert_eq!(db.branch_outcome(b"anchor").unwrap(), turborel::span::wire::Decision::Committed(2));
            db.branch_learned(b"anchor", 2).unwrap();
            // Its end record is not synced, as presumed abort needs it not
            // to be, so a commit after it makes it durable.
            committed(db, &["INSERT INTO T (K, V) VALUES (108, 'synced')"]);
        },
    },
    // [EXTENSION] RULES.md D4190. A range's bounds, as a hand-off sets them.
    Writer { kind: 39, run: |db| db.set_span_bounds(Bounds::serving(1, Interval::every(), (0, 2))).unwrap() },
];

/// An IVF index built of enough rows to train, so what it trained is
/// logged (RULES.md D1580).
fn trained(db: &Database) {
    committed(db, &["CREATE TABLE VT (K INTEGER, V VECTOR(4, FLOAT32))"]);
    let s = db.session("APP");
    for start in (0..700).step_by(100) {
        let values: Vec<String> = (start..start + 100)
            .map(|k| format!("({k}, TO_VECTOR('[{},{},{},{}]', 4, 'FLOAT32'))", k % 7, k % 11, k % 13, k % 17))
            .collect();
        s.run(&format!("INSERT INTO VT VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    committed(db, &["CREATE INDEX VT_V ON VT (V) USING ivf WITH (IVF.METRIC = EUCLIDEAN)"]);
}

/// An HNSW index whose links are logged as rows are inserted, one
/// rolled back (RULES.md D1584).
fn linked(db: &Database) {
    committed(db, &["CREATE TABLE HT (K INTEGER, V VECTOR(4, FLOAT32))", "CREATE INDEX HT_V ON HT (V) USING hnsw"]);
    let s = db.session("APP");
    for k in 0..60 {
        s.run(&format!("INSERT INTO HT VALUES ({k}, TO_VECTOR('[{},{},{},{}]', 4, 'FLOAT32'))", k % 7, k % 11, k % 13, k % 17)).unwrap();
    }
    s.commit().unwrap();
    s.run("INSERT INTO HT VALUES (99, TO_VECTOR('[9,9,9,9]', 4, 'FLOAT32'))").unwrap();
    s.rollback().unwrap();
}

/// Runs `sql` as `auth` and commits it.
fn committed_as(db: &Database, auth: &str, sql: &str) {
    let s = db.session(auth);
    exec(&s, sql).unwrap();
    s.commit().unwrap();
}

/// A group a load writes straight to a segment of a table of the column
/// store of no index (RULES.md D1146).
fn group_loaded(db: &Database) {
    committed(
        db,
        &["CREATE TABLE G (K INTEGER NOT NULL, V INTEGER) USING columnstore \
           WITH (COLUMNSTORE.GROUP_ROWS = 4096, COLUMNSTORE.LOAD = 'GROUPS')"],
    );
    let s = db.session("APP");
    let p = s.prepare("INSERT INTO G (K, V) VALUES (?, ?)").unwrap();
    let given: Vec<Vec<Value>> = (0..4096_i64).map(|k| vec![number(k), number(k % 7)]).collect();
    s.execute_prepared_rows(&p, &given, Load::Going).unwrap();
    s.execute_prepared_rows(&p, &[], Load::Ending).unwrap();
    s.commit().unwrap();
}

/// Table `name` of a CLOB, its row one of 300000 characters, more than a
/// chunk.
fn large_object(db: &Database, name: &str) {
    committed(db, &[&format!("CREATE TABLE {name} (C CLOB)")]);
    let s = db.session("APP");
    let text: String = (0..300_000).map(|i| if i % 9 == 0 { 'ß' } else { 'l' }).collect();
    let p = s.prepare(&format!("INSERT INTO {name} VALUES (?)")).unwrap();
    s.execute_prepared(&p, &[Value::Lob(Lob::of_text(&text))]).unwrap();
    s.commit().unwrap();
}

/// What the database holds, as its users see it, through a session of each
/// of `READERS`, and each user's limits, how it signs in, its default
/// role and whether its log of statements is on (RULES.md D1485, D2602,
/// D2730, D2981), and the entries of the log (D2985).
fn state(db: &Database) -> Vec<String> {
    let mut found = contents(db, &READERS);
    found.extend(db.statement_log().unwrap().iter().map(|(at, entry)| format!("entry {at}: {entry:?}")));
    for user in db.users().unwrap() {
        let logs = db.logs_statements(&user).unwrap();
        let user_held = (db.user_limits(&user).unwrap(), db.sign_in(&user).unwrap(), db.default_role(&user).unwrap(), logs);
        found.push(format!("user {user}: {user_held:?}"));
    }
    found.push(format!("bounds: {:?}", db.span_bounds()));
    found
}

/// The kinds of record in the log in `dir`, read as recovery will read
/// them, by a process opening it after a crash.
fn kinds_logged(dir: &Path) -> Vec<u8> {
    let (fs, held) = crate::database::files_at(dir);
    let (log, _) = FileLog::open(fs, &dir.join("log"), &turborel::hash::builtin(), &[], FileLogOptions::default()).unwrap();
    let kinds: Vec<u8> = log
        .read_from(Lsn(0))
        .map(|read| Record::decode(&read.unwrap().1, &Database::new().types().unwrap()).unwrap().change.kind())
        .collect();
    drop((log, held));
    kinds
}

/// Verifies: [DESIGN] RULES.md D57, D25 (the coverage of record kinds). For
/// every kind `record::KINDS` lists, a statement writes a record of it,
/// and a database crashed after it and recovered, by the replay of its
/// log, holds what it held before the crash, as each table's rows, each
/// index's entries, and the Information Schema, its definitions, settings
/// and users, their limits, how they sign in, their default roles and
/// whether they are protected among them, and its range's bounds; the
/// statements listed cover every kind.
#[test]
fn every_kind_of_record_is_written_and_replayed() {
    let mut covered: Vec<u8> = WRITERS.iter().map(|w| w.kind).chain(REPLICATED).collect();
    covered.sort_unstable();
    assert_eq!(covered, KINDS.to_vec(), "a statement for every kind of record but a replicated log's, and for none other");
    for writer in &WRITERS {
        let scratch = Scratch::new(&format!("replay-kind-{}", writer.kind));
        let dir = scratch.path("db");
        let (crashed, _) = open(&dir);
        base(&crashed);
        (writer.run)(&crashed);
        // What a batch left collected (RULES.md D920), as recovery leaves it.
        crashed.maintain().unwrap();
        let expected = state(&crashed);
        let logged = kinds_logged(&dir);
        assert!(logged.contains(&writer.kind), "kind {} written: {logged:?}", writer.kind);
        let (db, opened) = open(&dir);
        let Opened::Recovered(report) = opened else { panic!("kind {}: {opened:?}", writer.kind) };
        assert!(report.records > 0, "kind {}: {report:?}", writer.kind);
        assert_eq!(state(&db), expected, "kind {}", writer.kind);
        drop((db, crashed));
    }
}

/// Every file under `dir`, on disk, by path.
fn on_disk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Verifies: [DESIGN] RULES.md D57, D56 (the file manager's check). After
/// statements writing every kind of record but a second user's, a plug-in's table keeping a
/// file of its own, and a checkpoint, every file INFORMATION_SCHEMA.FILES
/// shows of CLASS DURABLE is in the export manifest, but the log's and the
/// catalog's, which their own stores carry;
/// each file in the directory on disk is listed, of those classes' kinds,
/// or the directory's lock; each listed has its length on disk and its
/// owner, the plug-in's own file the plug-in's; a file of no kind the
/// database knows is refused (SQLCODE -910), naming it; a database in
/// memory exports nothing (-910).
#[test]
fn every_durable_file_is_exported() {
    let scratch = Scratch::new("replicated-files");
    let dir = scratch.path("db");
    let db = Database::new();
    db.register_engine(keeping().0).unwrap();
    db.register_index_method(Box::new(Noted(BTreeMethod::in_memory(), Calls::default()))).unwrap();
    db.open_files(&os(), &dir, &OpenOptions::default()).unwrap();
    base(&db);
    // Each once, in an order they all run in. The index is altered before it
    // is dropped; the user made by the owner's statement alone.
    let order = WRITERS.iter().filter(|w| w.kind != 10 && w.kind != 16).chain(WRITERS.iter().filter(|w| w.kind == 10));
    for writer in order {
        (writer.run)(&db);
    }
    db.schema("CREATE SCHEMA AUTHORIZATION K CREATE TABLE P (K INTEGER) USING keeping").unwrap();
    db.checkpoint().unwrap();
    let manifest = db.export_manifest().unwrap();
    let listed: Vec<&Path> = manifest.iter().map(|f| f.path.as_path()).collect();
    let shown = rows(&db.session("U"), "SELECT PATH, KIND, CLASS FROM INFORMATION_SCHEMA.FILES").unwrap();
    let durable: Vec<(String, String)> = shown
        .iter()
        .filter_map(|row| {
            let mut fields = row.split(',');
            let (path, kind, class) = (fields.next()?, fields.next()?, fields.next()?);
            (class == "DURABLE").then(|| (path.to_owned(), kind.to_owned()))
        })
        .collect();
    assert!(durable.iter().any(|(_, kind)| kind == "DATA") && durable.iter().any(|(_, kind)| kind == "PLUGIN"), "{shown:?}");
    for (path, kind) in &durable {
        let carried = kind == "LOG" || kind == "CATALOG";
        assert!(carried || listed.contains(&Path::new(path)), "{path}, of {kind}, registered durable, is in the manifest");
    }
    for path in on_disk(&dir) {
        let name = path.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/");
        // The member file is the node's own (RULES.md D3670), no file of the state.
        let elsewhere = ["lock", "member", "catalog.", "data.shadow", "log/", "undo/", "tmp/"].iter().any(|p| name.starts_with(p));
        assert_eq!(listed.contains(&path.as_path()), !elsewhere, "{name}");
    }
    for file in &manifest {
        assert_eq!(file.length, std::fs::metadata(&file.path).unwrap().len(), "{}", file.path.display());
    }
    let owner = |p: PathBuf| manifest.iter().find(|f| f.path == p).map(|f| f.owner.clone());
    assert_eq!(owner(dir.join("data")), Some(FileOwner::Database));
    assert_eq!(owner(dir.join("plugins").join("keeping").join("P")), Some(FileOwner::Plugin("keeping".into())));

    std::fs::write(dir.join("stray"), b"state").unwrap();
    let refused = db.export_manifest().unwrap_err();
    assert_eq!(refused.code, Code::Api);
    assert!(refused.msg.contains("stray"), "{refused}");
    std::fs::remove_file(dir.join("stray")).unwrap();
    assert_eq!(db.export_manifest().unwrap(), manifest);
    assert_eq!(Database::new().export_manifest().err().map(|e| e.code), Some(Code::Api));
}

/// Verifies: [DESIGN] RULES.md D3510. What a database's directory holds of
/// its node's own is never exported: the node's certificates and key in
/// `tls/`, a database's own configuration file, and the requests an
/// offline command stages on a member and their outcome, beside the lock
/// and the member file. The manifest is the same with each there, and a
/// file of no kind the database knows is refused still (SQLCODE -910).
/// Regression test (R-TEST-7): `tls/ca.pem`, which `turboreld tls init`
/// writes, was refused as a file of no kind known, so BACKUP DATABASE and
/// the state transfer that seeds a new member failed on such a directory.
#[test]
fn a_node_s_own_files_are_never_exported() {
    let scratch = Scratch::new("replicated-node-files");
    let dir = scratch.path("db");
    let db = Database::new();
    db.open_files(&os(), &dir, &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    db.checkpoint().unwrap();
    let manifest = db.export_manifest().unwrap();
    std::fs::create_dir_all(dir.join("tls")).unwrap();
    for own in ["tls/ca.pem", "tls/chain.pem", "tls/key.pem", "turboreld.toml", "owner-recovery", "owner-recovery-outcome", "alone"] {
        std::fs::write(dir.join(own), b"the node's").unwrap();
    }
    std::fs::write(dir.join("member"), b"1=localhost:7423\n").unwrap();
    assert_eq!(db.export_manifest().unwrap(), manifest);
    assert!(turborel::db::export::NODE_FILES.contains(&"tls"));
    std::fs::write(dir.join("tls.pem"), b"state").unwrap();
    let refused = db.export_manifest().unwrap_err();
    assert_eq!(refused.code, Code::Api);
    assert!(refused.msg.contains("tls.pem"), "{refused}");
    db.close().unwrap();
}
