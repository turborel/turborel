//! \[EXTENSION\] A range made new joins its chain holding the chain's
//! catalog, and holds it until it takes its keys (RULES.md D4240 to
//! D4242). A definition run while keys move to it reaches it as its
//! source's peer, one that differs at the cutover undoes the hand-off,
//! and a range told to take a catalog it holds already takes it as done.

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::error::Code;
use turborel::span::wire::HAND;
use turborel::span::bounds::State;
use turborel::span::{Bounds, Interval};

use super::{ROWS, held, incoming, keys, ran, ranges, run};
use crate::common::{exec, rows};

/// The mark of a hand-off's message that closes the target's bounds
/// lock, which the source sends just before its cutover
/// (`span/wire/hand.rs`).
const CLOSE: u8 = 5;

/// The table APP.U.
fn u() -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: "U".into() }
}

/// Makes `table`, by APP on `db`'s node, committed.
fn make(db: &Database, table: &str) {
    let s = db.session("APP");
    exec(&s, &format!("CREATE TABLE {table} (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)")).unwrap();
    s.commit().unwrap();
}

/// Makes APP.U, by APP on `db`'s node, committed.
fn make_u(db: &Database) {
    make(db, "U");
}

/// `db`'s range names `peer` its peer, as a split into `peer` cut short
/// after `peer` joined the chain leaves it.
fn named_peer(db: &Database, peer: u64) {
    let own = db.span_bounds().unwrap();
    db.set_span_bounds(Bounds { peer, ..own }).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D4240, D4242. Range 1 split into range
/// 2, a split of range 2 into range 3 is cut short after range 3 took
/// range 2's catalog, so range 2 names range 3 its peer, and no
/// neighbour names range 3. A table made on range 1's node reaches range
/// 3 through range 2's answer, and one made on range 2's node through
/// its own peer, each with its tag. The fingerprints stay the same, and
/// the split run again moves the rows, after which range 2 names no peer
/// and the rows of a new table are written and read over the chain.
#[test]
fn a_definition_made_while_keys_move_reaches_the_range_made_new() {
    let (dbs, _views) = ranges(3);
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    dbs[2].adopt_catalog(&dbs[1].catalog_image().unwrap()).unwrap();
    let none = Interval { low: Vec::new(), high: Some(Vec::new()) };
    dbs[2].set_span_bounds(Bounds { state: State::Incoming, peer: 2, ..Bounds::serving(3, none, (2, 0)) }).unwrap();
    named_peer(&dbs[1], 3);
    make_u(&dbs[0]);
    make(&dbs[1], "W");
    for table in [u(), QualifiedName { auth: "APP".into(), ident: "W".into() }] {
        assert!(dbs[0].span_tag(&table).unwrap().is_some_and(|tag| tag != 0));
        assert_eq!(dbs[2].span_tag(&table).unwrap(), dbs[0].span_tag(&table).unwrap(), "range 3 made it with the same tag");
    }
    assert_eq!(dbs[2].catalog_fingerprint().unwrap(), dbs[1].catalog_fingerprint().unwrap());
    ran(&dbs[0], "ALTER RANGE 2 SPLIT AT APP.T (150) INTO RANGE 3");
    assert_eq!([held(&dbs[0]), held(&dbs[1]), held(&dbs[2])], [keys(0, 100), keys(100, 150), keys(150, ROWS)]);
    assert_eq!(dbs[1].span_bounds().map(|b| (b.peer, b.above)), Some((0, 3)));
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO U VALUES (1, 1), (120, 1), (190, 1)").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM U").unwrap(), ["3"]);
}

/// Verifies: [EXTENSION] RULES.md D4240, D4242. A split whose source
/// names range 2 its peer before range 2 took any catalog, as a crash
/// between the two leaves it, lets a table be made on range 1's node,
/// which range 2 is asked and runs nothing of. The split run again
/// sends range 2 the catalog with that table in it, and moves the rows.
#[test]
fn a_range_named_peer_before_it_took_a_catalog_runs_no_definition() {
    let (dbs, _views) = ranges(2);
    named_peer(&dbs[0], 2);
    make_u(&dbs[0]);
    assert_eq!(dbs[1].span_tag(&u()).unwrap(), None, "range 2 made nothing");
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    assert_eq!(dbs[1].span_tag(&u()).unwrap(), dbs[0].span_tag(&u()).unwrap());
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, 100), keys(100, ROWS)));
}

/// Verifies: [EXTENSION] RULES.md D4241. Range 2, incoming from range 1
/// after a hand-off cut short, misses a table made on range 1's node
/// while range 1 names no peer, so their fingerprints differ. A split
/// into range 2 run again is refused with SQLCODE -900, and no row
/// moves. A split into range 3, made new, moves them.
#[test]
fn a_range_made_new_holding_another_catalog_takes_no_keys() {
    let (dbs, _views) = ranges(3);
    incoming(&dbs, Vec::new());
    make_u(&dbs[0]);
    assert_eq!(dbs[1].span_tag(&u()).unwrap(), None);
    assert_ne!(dbs[1].catalog_fingerprint().unwrap(), dbs[0].catalog_fingerprint().unwrap());
    assert_eq!(run(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2"), Err(Code::Unsupported));
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, ROWS), Vec::new()));
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 3");
    assert_eq!((held(&dbs[0]), held(&dbs[2])), (keys(0, 100), keys(100, ROWS)));
}

/// Verifies: [EXTENSION] RULES.md D4241. A table made on range 2 alone,
/// as range 1 is about to close range 2's bounds lock for the cutover of
/// a split into it, leaves range 2 holding a catalog other than range
/// 1's. The cutover finds so and undoes the split with SQLSTATE 40001:
/// every row stays range 1's, which still serves every key, naming
/// range 2 its peer.
#[test]
fn a_catalog_changed_before_the_cutover_undoes_the_hand_off() {
    let (dbs, views) = ranges(2);
    let two = dbs[1].clone();
    views[0].before_sending(vec![HAND, CLOSE], move || {
        two.schema("CREATE SCHEMA AUTHORIZATION ZED CREATE TABLE Z (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    });
    assert_eq!(run(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2"), Err(Code::Conflict));
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, ROWS), Vec::new()));
    let own = dbs[0].span_bounds().unwrap();
    assert_eq!((own.keys, own.peer, own.handing), (Interval::every(), 2, None));
}

/// Verifies: [EXTENSION] RULES.md D3791, D4241. A range told to take a
/// catalog it holds already, as after a crash between taking it and
/// being named incoming, takes it as done, and holds the same
/// fingerprint. Told to take one another table was since added to, it
/// is refused, SQLCODE -900.
#[test]
fn a_range_takes_a_catalog_it_holds_already_as_done() {
    let source = Database::new();
    source.schema(super::SCHEMA).unwrap();
    let made = Database::new();
    made.adopt_catalog(&source.catalog_image().unwrap()).unwrap();
    made.adopt_catalog(&source.catalog_image().unwrap()).unwrap();
    assert_eq!(made.catalog_fingerprint().unwrap(), source.catalog_fingerprint().unwrap());
    source.schema("CREATE SCHEMA AUTHORIZATION ZED CREATE TABLE Z (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    assert_eq!(made.adopt_catalog(&source.catalog_image().unwrap()).map_err(|e| e.code), Err(Code::Unsupported));
}
