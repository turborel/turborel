//! The tests of what a session's worker does with a request.

use turborel::db::Database;
use turborel_protocol::Completed;

use super::*;

/// A session of user X, of a database whose table X.T is empty.
fn held() -> Held {
    granted(Capabilities::NONE)
}

/// As `held`, its client granted `granted`.
fn granted(granted: Capabilities) -> Held {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL)").unwrap();
    let serves = Serves { db: db.clone(), requests: Arc::default(), present: None };
    Held::new(db.session("X"), serves, granted)
}

/// The replies `work` gathers in `held`, with batches too large for
/// anything to be sent ahead.
fn run(held: &mut Held, work: Work) -> Vec<Reply> {
    let mut sink = |_: Vec<Reply>| Ok(());
    let mut out = Outgoing::new(&mut sink, 1 << 20);
    held.handle(work, &mut out, 8).unwrap();
    out.gathered
}

/// Whether `replies` is one completion, of a transaction `active` or
/// not.
fn completed(replies: &[Reply], active: bool) -> bool {
    let [Reply::Complete(Completed { sqlcode: 0_i32, active: a, .. })] = replies else { return false };
    *a == active
}

/// The work of the Query `sql`, the transaction ended with it if `ends`.
fn query(sql: &str, ends: bool) -> Work {
    Work::Query { sql: sql.to_owned(), ends, attributes: None, multi: false }
}

/// The work that executes statement 1, at most `rows` rows sent, the
/// transaction ended with it if `ends`.
fn execute(rows: u32, ends: bool) -> Work {
    Work::Execute { at: (1, 0), values: Vec::new(), rows, ends, attributes: None, scroll: false }
}

/// The work that fetches at most `rows` rows of the cursor of statement
/// `n`, the first where `to` moves it.
fn fetch(n: u32, rows: u32, to: Orientation) -> Work {
    Work::Fetch((n, 0), (rows, to))
}

/// The values of the rows `replies` hold, each as SQL shows it, in order.
fn values(replies: &[Reply]) -> Vec<String> {
    let of = |reply: &Reply| -> Vec<String> {
        if let Reply::Rows(rows) = reply { rows.iter().map(|row| row[0].to_string()).collect() } else { Vec::new() }
    };
    replies.iter().flat_map(of).collect()
}

/// The work that inserts `k`, the transaction ended with it if `ends`.
fn insert(k: i32, ends: bool) -> Work {
    query(&format!("INSERT INTO T VALUES ({k})"), ends)
}

/// Verifies: [EXTENSION] [DESIGN] RULES.md D45. A request that ends the
/// transaction with its statement commits it once the statement is done,
/// or rolls it back if the statement failed. Its one reply says no
/// transaction is active. One that does not end it leaves it active.
#[test]
fn a_request_that_ends_its_transaction_commits_or_rolls_back() {
    let mut held = held();
    assert!(completed(&run(&mut held, insert(1_i32, true)), false), "committed");
    assert!(held.session.transaction().is_none());
    assert!(completed(&run(&mut held, insert(2_i32, false)), true), "left active");
    let failed = run(&mut held, query("INSERT INTO T VALUES ('x')", true));
    assert!(matches!(failed.as_slice(), [Reply::Error(Failure { active: false, .. })]), "{failed:?}");
    assert!(held.session.transaction().is_none(), "rolled back");
    let counted = run(&mut held, query("SELECT COUNT(*) FROM T", true));
    {
        let Reply::Rows(rows) = &counted[1] else { panic!("the second insert undone: {counted:?}") };
        assert_eq!(rows[0][0].to_string(), "1", "the second insert undone: {counted:?}");
    }
    assert!(matches!(counted.as_slice(), [Reply::Description(_), Reply::Rows(_), Reply::Complete(Completed { active: false, .. })]));
}

/// Verifies: [EXTENSION] [DESIGN] RULES.md D45. A prepared query's
/// execution sends its rows with no Description. With its cursor left
/// open, the transaction its request would end stays active through the
/// fetches after. One whose rows are all sent ends it.
#[test]
fn a_cursor_left_open_keeps_the_transaction_its_request_would_end() {
    let mut held = held();
    run(&mut held, Work::Prepare(1, "SELECT K FROM T".into()));
    run(&mut held, insert(3_i32, false));
    run(&mut held, insert(4_i32, false));
    let opened = run(&mut held, execute(1, true));
    assert!(matches!(opened.as_slice(), [Reply::Rows(_), Reply::Suspended]), "no Description: {opened:?}");
    assert!(held.session.transaction().is_some(), "its cursor open");
    let rest = run(&mut held, fetch(1, 0, Orientation::Next));
    assert!(matches!(rest.as_slice(), [Reply::Rows(_), Reply::Complete(Completed { active: true, .. })]), "{rest:?}");
    assert!(completed(&run(&mut held, execute(0, true))[1..], false));
}

/// Verifies: [DESIGN] RULES.md D42. A statement that fails with its
/// Description and rows gathered, none sent ahead, sends neither. A reply
/// gathered before it, of a request pipelined ahead, still goes, and so do
/// its own notices. One that failed after a batch was sent ahead keeps the
/// rows gathered since, as its Description went with that batch.
/// Regression test (R-TEST-7). A statement canceled at its first fetch
/// sent its Description before its Error, so a client printed the columns
/// of a result it never had.
#[test]
fn a_statement_failed_before_its_rows_sends_no_description() {
    let mut sink = |_: Vec<Reply>| Ok(());
    let mut out = Outgoing::new(&mut sink, 1 << 20);
    out.gathered.push(Reply::Pong);
    let mark = out.mark();
    out.gathered.push(Reply::Description(Vec::new()));
    out.rows(&mut vec![Vec::new()]);
    out.gathered.push(Reply::Suspended);
    out.unanswered(mark);
    assert!(matches!(out.gathered.as_slice(), [Reply::Pong, Reply::Suspended]), "{:?}", out.gathered);
    let sent_ahead = out.mark();
    out.gathered.push(Reply::Description(Vec::new()));
    assert!(out.send().is_ok());
    out.rows(&mut vec![Vec::new()]);
    out.unanswered(sent_ahead);
    assert!(matches!(out.gathered.as_slice(), [Reply::Rows(_)]), "its Description sent ahead, its rows go after");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §13.3] RULES.md D3533. A
/// cursor an Execute opens scrollable sends its rows from before the
/// first. A Fetch moves it first as its orientation says, LAST or ABSOLUTE
/// from the last, and sends each next row after. A move that finds no row
/// completes with no data, and the cursor stays open past its last row.
/// The transaction its Execute would end, `fetch-ends` granted, ends at its
/// Close alone.
#[test]
fn a_scrollable_cursor_moves_and_stays_open_until_closed() {
    let mut held = granted(Capabilities::of(&[turborel_protocol::capability::FETCH_ENDS]));
    run(&mut held, Work::Prepare(1, "SELECT K FROM T ORDER BY K".into()));
    for k in 1_i32..=3_i32 {
        run(&mut held, insert(k, false));
    }
    let opened = run(&mut held, Work::Execute { at: (1, 0), values: Vec::new(), rows: 2, ends: true, attributes: None, scroll: true });
    assert!(matches!(opened.last(), Some(Reply::Suspended)), "{opened:?}");
    assert_eq!(values(&opened), ["1", "2"]);
    let last = run(&mut held, fetch(1, 1, Orientation::Last));
    assert_eq!(values(&last), ["3"]);
    assert!(matches!(last.last(), Some(Reply::Suspended)), "on a row: {last:?}");
    let past = run(&mut held, fetch(1, 0, Orientation::Next));
    assert!(matches!(past.as_slice(), [Reply::Complete(Completed { sqlcode: 100_i32, .. })]), "no data: {past:?}");
    let back = run(&mut held, fetch(1, 0, Orientation::Absolute(-2)));
    assert_eq!(values(&back), ["2", "3"]);
    assert!(matches!(back.last(), Some(Reply::Complete(Completed { sqlcode: 0_i32, active: true, .. }))), "{back:?}");
    assert!(held.session.transaction().is_some(), "open past its last row, the transaction too");
    assert!(completed(&run(&mut held, Work::Close((1, 0))), false), "ended at its Close");
}

/// Verifies: [ISO/IEC 9075:1992 §13.3 SR3] RULES.md D3533. A Fetch of an
/// orientation other than NEXT, of a cursor not opened scrollable, fails
/// with SQLSTATE 42000, and the cursor stays open as it was.
#[test]
fn a_cursor_not_scrollable_fetches_next_alone() {
    let mut held = held();
    run(&mut held, Work::Prepare(2, "SELECT K FROM T ORDER BY K".into()));
    for k in 1_i32..=3_i32 {
        run(&mut held, insert(k, false));
    }
    run(&mut held, Work::Execute { at: (2, 0), values: Vec::new(), rows: 1, ends: false, attributes: None, scroll: false });
    let refused = run(&mut held, fetch(2, 1, Orientation::Prior));
    let [Reply::Error(failure)] = refused.as_slice() else { panic!("refused: {refused:?}") };
    assert_eq!(failure.sqlstate, "42000");
    assert_eq!(values(&run(&mut held, fetch(2, 1, Orientation::Next))), ["2"], "kept open as it was");
}
