//! \[EXTENSION\] An extension's objects that a registry the states share
//! holds weakly go as its drop is published (RULES.md D169), though
//! another session keeps the older state that holds the extension. Each is
//! then refused by name as a name no extension ever served is. Languages
//! are tested in `languages.rs`.

use turborel::db::{Database, Session};

use super::{kinds, state};
use crate::common::rows;
use crate::plugins::fixture::plugged;

/// Drops `extension` in `s` and commits, while another session of `db`
/// keeps the state from before, which holds it. That session, kept.
fn dropped_while_kept(db: &Database, s: &Session, extension: &str) -> Session {
    let idle = db.session("U");
    assert_eq!(rows(&idle, "VALUES 1").unwrap(), ["1"], "its state holds the extension");
    idle.commit().unwrap();
    s.run(&format!("DROP EXTENSION {extension}")).unwrap();
    s.commit().unwrap();
    idle
}

/// The SQLSTATE of the statement `sql` run in `s`, which must fail. A
/// definition is run, as a cursor is opened of a query alone.
fn refused(s: &Session, sql: &str) -> String {
    s.run(sql).expect_err(sql).sqlstate().as_str().to_owned()
}

/// The SQLSTATE of `sql` of a name no extension ever served, `UNHEARD`,
/// as `check` finds it.
fn unheard(s: &Session, (sql, check): (&dyn Fn(&str) -> String, fn(&Session, &str) -> String)) -> String {
    let failed = check(s, &sql("UNHEARD"));
    s.rollback().unwrap();
    failed
}

/// The example extension created by U in a new database.
fn example(test: &str) -> (crate::common::Scratch, Database) {
    let (scratch, db) = plugged(test);
    let s = db.session("U");
    s.run("CREATE EXTENSION example").unwrap();
    s.commit().unwrap();
    (scratch, db)
}

/// Verifies: [EXTENSION] RULES.md D169, D221. A dropped extension's
/// ranking is no FULLTEXT.RANKING once the drop is published.
#[test]
fn a_dropped_extensions_ranking_is_none() {
    let (_scratch, db) = kinds("plugin-kinds-dropped-ranking", "");
    let s = db.session("U");
    s.run("CREATE TABLE DOCS (ID INTEGER NOT NULL UNIQUE, BODY VARCHAR(200))").unwrap();
    s.commit().unwrap();
    let ranked = |name: &str| format!("CREATE INDEX DOCS_BODY ON DOCS (BODY) USING fulltext WITH (FULLTEXT.RANKING = {name})");
    let unknown = unheard(&s, (&ranked, refused));
    let _kept = dropped_while_kept(&db, &s, "kinds");
    assert_eq!(refused(&s, &ranked("COUNTED")), unknown, "COUNTED went with its extension");
}

/// Verifies: [EXTENSION] RULES.md D169, D221. A dropped extension's
/// quantizer is no DISKANN.QUANTIZER once the drop is published.
#[test]
fn a_dropped_extensions_quantizer_is_none() {
    let (_scratch, db) = kinds("plugin-kinds-dropped-quantizer", "");
    let s = db.session("U");
    s.run("CREATE TABLE V (K INTEGER PRIMARY KEY, E VECTOR(4))").unwrap();
    s.commit().unwrap();
    let quantized = |name: &str| {
        format!(
            "CREATE INDEX V_E ON V (E) USING DISKANN WITH (DISKANN.METRIC = EUCLIDEAN, DISKANN.QUANTIZER = {name}, DISKANN.PQ_BYTES = 2)"
        )
    };
    let unknown = unheard(&s, (&quantized, refused));
    let _kept = dropped_while_kept(&db, &s, "kinds");
    assert_eq!(refused(&s, &quantized("FIRSTS")), unknown, "FIRSTS went with its extension");
}

/// Verifies: [EXTENSION] RULES.md D169. A dropped extension's metric is
/// no metric of VECTOR_DISTANCE once the drop is published.
#[test]
fn a_dropped_extensions_metric_is_none() {
    let (_scratch, db) = example("plugin-dropped-metric");
    let s = db.session("U");
    s.run("CREATE TABLE V (K INTEGER PRIMARY KEY, E VECTOR(2))").unwrap();
    s.run("INSERT INTO V VALUES (1, '[1, 2]')").unwrap();
    s.commit().unwrap();
    let distance = |name: &str| format!("SELECT VECTOR_DISTANCE(E, '[4, 6]', {name}) FROM V");
    assert_eq!(rows(&s, &distance("TAXICAB")).unwrap(), ["7E0"]);
    s.commit().unwrap();
    let unknown = unheard(&s, (&distance, state));
    let _kept = dropped_while_kept(&db, &s, "example");
    assert_eq!(state(&s, &distance("TAXICAB")), unknown, "TAXICAB went with its extension");
}

/// Verifies: [EXTENSION] RULES.md D169. A dropped extension's embedding
/// model is no model TYPE once the drop is published.
#[test]
fn a_dropped_extensions_model_is_none() {
    let (_scratch, db) = example("plugin-dropped-model");
    let s = db.session("U");
    let model = |name: &str| format!("CREATE EMBEDDING MODEL W WITH (TYPE = '{name}')");
    let unknown = unheard(&s, (&model, refused));
    let _kept = dropped_while_kept(&db, &s, "example");
    assert_eq!(refused(&s, &model("VOWELS")), unknown, "VOWELS went with its extension");
}
