//! The program and a store's journal (RULES.md D3592 to D3594). A
//! database whose commits a journal acknowledged, left without its close,
//! is refused to an opener without the journal, and `--discard-journal`
//! gives the journal up by its id, logging that it did.

use std::path::Path;

use turborel::db::{Database, OpenOptions};
use turborel::error::SqlState;
use turborel::value::Value;
use turborel_test_support::Scratch;
use turboreld::Command;

/// The database at `dir` given STORAGE.STORE `store` and STORAGE.JOURNAL
/// `journals`, if named, as a server given them opens it.
fn opening(dir: &Path, store: &str, journals: Option<&Path>) -> turborel::error::Result<Database> {
    let db = Database::new();
    db.set_setting("STORAGE.STORE", &Value::Char(store.into()))?;
    if let Some(journals) = journals {
        db.set_setting("STORAGE.JOURNAL", &Value::Char(journals.display().to_string().into()))?;
    }
    let fs = db.file_system()?;
    db.open_files(&fs, dir, &OpenOptions::default())?;
    Ok(db)
}

/// Verifies: [EXTENSION] RULES.md D3593, D3594. A database on a store
/// whose journal acknowledged its commits, dropped without its close, is
/// refused to an opener without the journal with SQLSTATE TBS02, naming
/// the journal. `turboreld --discard-journal` of another id is refused as
/// well; of that id it opens the database, says so, and logs
/// `journal_discarded` with the id, after which a plain opener opens it.
#[test]
fn the_program_gives_a_journal_up_by_its_id() {
    let scratch = Scratch::new("turboreld-discard-journal");
    std::fs::create_dir_all(scratch.path("store")).unwrap();
    let store = format!("dir:{}", scratch.path("store").display());
    let dir = scratch.path("db");
    let db = opening(&dir, &store, Some(&scratch.path("journals"))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    drop((s, db));
    let refused = opening(&dir, &store, None).unwrap_err();
    assert_eq!(refused.sqlstate(), SqlState::JOURNAL_MISSING, "{refused}");
    let id = refused.msg.split("names the journal ").nth(1).unwrap().split_whitespace().next().unwrap().trim_end_matches(',').to_owned();
    let log = scratch.path("turboreld.log");
    let line = |id: &str| format!("--dir {} --set STORAGE.STORE={store} --log {} --discard-journal {id}", dir.display(), log.display());
    let words = |id: &str| line(id).split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let Ok(Command::DiscardJournal(config, given)) = turboreld::parse(&words("0123")) else { panic!("a discard") };
    let wrong = turboreld::run_discard(&config, &given, &mut Vec::new()).unwrap_err();
    assert!(wrong.contains("TBS02"), "{wrong}");
    let Ok(Command::DiscardJournal(config, given)) = turboreld::parse(&words(&id)) else { panic!("a discard") };
    let mut out = Vec::new();
    turboreld::run_discard(&config, &given, &mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("the journal {id} is given up: the database opened as its newest manifest holds it\n")
    );
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains(&format!(r#""event":"journal_discarded","journal":"{id}""#)), "{logged}");
    opening(&dir, &store, None).unwrap().close().unwrap();
}
