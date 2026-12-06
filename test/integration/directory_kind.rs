//! The member file, which records in a database's directory whether it
//! holds a database kept by no group or a member of a replica group
//! (RULES.md D3670). A first opening writes it before anything else, a
//! first opening of the other kind is refused before anything is read or
//! changed, a directory made before the record takes the kind it is
//! opened as, and a record a crash left staged is removed.

use std::path::Path;

use turborel::db::{Database, DirectoryKind, FileLogs, MEMBER_FILE, OpenOptions, Opened, recorded_kind};
use turborel::error::Code;
use turborel::log::FileLogOptions;

use crate::common::{Scratch, os, rows};

/// The text of the member file of `dir`.
fn member_file(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(MEMBER_FILE)).unwrap()
}

/// A database opened alone from `dir`, as `Database::open` does.
fn alone(dir: &Path) -> turborel::error::Result<(Database, Opened)> {
    let db = Database::new();
    let opened = db.open_files(&os(), dir, &OpenOptions::default())?;
    Ok((db, opened))
}

/// A database opened from `dir` to follow a group's log, kept in the
/// directory's own file log, as a member's is.
fn member(dir: &Path) -> turborel::error::Result<Database> {
    let db = Database::new();
    db.set_log_storage(Box::new(FileLogs { options: FileLogOptions::default() }))?;
    db.open_following(&os(), dir, &OpenOptions::default())?;
    Ok(db)
}

/// Verifies: [EXTENSION] RULES.md D3670. A database made by its first
/// opening alone records itself kept by no group, and one made by its
/// first opening as a member records itself a member, each before its
/// catalog, data or log is made. Each opens again as it was made.
#[test]
fn a_directory_made_records_what_it_holds() {
    let scratch = Scratch::new("kind-made");
    let (db, opened) = alone(&scratch.path("alone")).unwrap();
    assert_eq!(opened, Opened::Created);
    assert_eq!(member_file(&scratch.path("alone")), "standalone\n");
    db.close().unwrap();
    let following = member(&scratch.path("member")).unwrap();
    assert_eq!(member_file(&scratch.path("member")), "member\n");
    assert_eq!(recorded_kind(&*os(), &scratch.path("member")).unwrap(), Some(DirectoryKind::Member));
    following.close().unwrap();
    alone(&scratch.path("alone")).unwrap().0.close().unwrap();
    member(&scratch.path("member")).unwrap().close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3670. A directory holding a database
/// kept by no group, opened to follow a group's log as a member's would
/// be, is refused (SQLCODE -910), saying how a database kept alone becomes
/// a member. Its files are left as they were, so it opens alone again
/// holding its rows. Regression test (R-TEST-7): it opened as a member,
/// its log taken for the group's, though nothing said it was one.
#[test]
fn a_database_kept_alone_is_not_opened_as_a_member() {
    let scratch = Scratch::new("kind-alone-as-member");
    let dir = scratch.path("db");
    let (db, _) = alone(&dir).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    db.close().unwrap();
    let refused = member(&dir).err().unwrap();
    assert_eq!(refused.code, Code::Api, "{refused}");
    assert!(refused.msg.contains("is not started as a member"), "{refused}");
    assert!(refused.msg.contains("ALTER DATABASE REPLICATION MEMBERS"), "{refused}");
    assert_eq!(member_file(&dir), "standalone\n");
    let (again, opened) = alone(&dir).unwrap();
    assert_eq!(opened, Opened::Reopened);
    assert_eq!(rows(&again.session("A"), "SELECT K FROM T"), Ok(vec!["1".to_owned()]));
    again.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3670. A member's directory opened alone
/// is refused (SQLCODE -910), saying how its data is kept alone, and is
/// left as it was, so it opens as a member again. Regression test
/// (R-TEST-7): it opened alone over the group's journal.
#[test]
fn a_member_is_not_opened_alone() {
    let scratch = Scratch::new("kind-member-alone");
    let dir = scratch.path("db");
    member(&dir).unwrap().close().unwrap();
    let refused = alone(&dir).err().unwrap();
    assert_eq!(refused.code, Code::Api, "{refused}");
    assert!(refused.msg.contains("is not opened alone"), "{refused}");
    assert!(refused.msg.contains("restore a backup"), "{refused}");
    assert_eq!(member_file(&dir), "member\n");
    member(&dir).unwrap().close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3670. A directory holding a database
/// but no member file was made before the record was kept. It opens as it
/// is asked to, alone here, and its record is written once it has, so a
/// member's opening is refused from then on. A member file of none of the
/// three forms is refused (SQLCODE -916).
#[test]
fn a_directory_made_before_the_record_takes_the_kind_it_opens_as() {
    let scratch = Scratch::new("kind-before");
    let dir = scratch.path("db");
    alone(&dir).unwrap().0.close().unwrap();
    std::fs::remove_file(dir.join(MEMBER_FILE)).unwrap();
    let (db, opened) = alone(&dir).unwrap();
    assert_eq!(opened, Opened::Reopened);
    assert_eq!(member_file(&dir), "standalone\n");
    db.close().unwrap();
    assert_eq!(member(&dir).err().map(|e| e.code), Some(Code::Api));
    std::fs::write(dir.join(MEMBER_FILE), "replica\n").unwrap();
    assert_eq!(alone(&dir).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [EXTENSION] RULES.md D3670. A kill before the record was
/// synced and renamed into place leaves its staged file, written in part,
/// and nothing else. The directory opens as a database made new, records
/// itself, and the staged file is gone. A kill after the record and before
/// the catalog leaves the record, and a staged file of a later write, and
/// the directory opens as the kind it records, made new, the staged file
/// gone, and refuses the other.
#[test]
fn a_kill_before_the_record_is_synced_leaves_a_directory_that_opens() {
    let scratch = Scratch::new("kind-killed");
    let dir = scratch.path("db");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("member.staged"), "memb").unwrap();
    let (db, opened) = alone(&dir).unwrap();
    assert_eq!(opened, Opened::Created);
    assert_eq!(member_file(&dir), "standalone\n");
    assert!(!dir.join("member.staged").exists());
    db.close().unwrap();

    let recorded = scratch.path("recorded");
    std::fs::create_dir_all(&recorded).unwrap();
    std::fs::write(recorded.join(MEMBER_FILE), "member\n").unwrap();
    std::fs::write(recorded.join("member.staged"), "standalone\n").unwrap();
    assert_eq!(alone(&recorded).err().map(|e| e.code), Some(Code::Api), "the kind it records");
    member(&recorded).unwrap().close().unwrap();
    assert_eq!(member_file(&recorded), "member\n");
    assert!(!recorded.join("member.staged").exists());
}
