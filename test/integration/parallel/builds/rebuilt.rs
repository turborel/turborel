//! Recovery's mending against a rebuild (RULES.md D1497, D2750). Each
//! built-in method's index, reopened as its checkpoint left it after a
//! crash in the middle of a transaction's writes, is mended to hold what
//! the same index built anew over the recovered table holds, entry by
//! entry. So is one whose rows all share one key, grown past a page
//! of entries after its checkpoint, or shrunk below one.

use std::path::Path;

use super::cases::{Case, ROWS, cases};
use super::{alike, create, held, number, readied};
use crate::common::{Scratch, after_crash, exec, rows};
use turborel::db::{Database, OpenOptions, Opened, Session};

/// The database of files in `dir`, mending on one thread.
fn on_files(dir: &Path) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &number(1)).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    readied(&db, 1);
    (db, opened)
}

/// `case`'s table of half its rows in a database of files in `dir`, its
/// index made and checkpointed. Then the other half is inserted, rows are
/// updated and deleted and that is committed. A second transaction
/// inserts, updates and deletes more and is left open, its changes in the
/// pages of a second checkpoint. Then another transaction inserts, updates
/// and deletes yet more and commits, and the database crashes. The
/// database opened again, mended, and the open transaction's session,
/// kept until then.
fn crashed_mid_write(case: &Case, dir: &Path) -> (Database, Session) {
    let half = ROWS >> 1_u32;
    let (crashed, _) = on_files(dir);
    (case.define)(&crashed);
    let s = crashed.session("S");
    case.insert(&s, 0..half);
    s.commit().unwrap();
    create(case, &s);
    crashed.checkpoint().unwrap();
    case.insert(&s, half..ROWS - 200);
    exec(&s, &format!("UPDATE {} SET N = N + {ROWS} WHERE N < 100", case.table)).unwrap();
    exec(&s, &format!("DELETE FROM {} WHERE N >= {half} AND N < {}", case.table, half + 100)).unwrap();
    s.commit().unwrap();
    case.insert(&s, ROWS - 200..ROWS);
    exec(&s, &format!("UPDATE {} SET N = N + {ROWS} WHERE N >= 100 AND N < 200", case.table)).unwrap();
    exec(&s, &format!("DELETE FROM {} WHERE N >= 200 AND N < 300", case.table)).unwrap();
    crashed.checkpoint().unwrap();
    let other = crashed.session("S");
    case.insert(&other, 3 * ROWS..3 * ROWS + 200);
    exec(&other, &format!("UPDATE {} SET N = N + {} WHERE N >= 300 AND N < 400", case.table, 5 * ROWS)).unwrap();
    exec(&other, &format!("DELETE FROM {} WHERE N >= 400 AND N < 500", case.table)).unwrap();
    other.commit().unwrap();
    drop((other, crashed));
    let (db, opened) = on_files(dir);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone > 0 && report.undone > 0), "{}: {opened:?}", case.method);
    (db, s)
}

/// The row numbered `n` of `method`'s table, of the one key every row
/// shares, or none if the method is not one of the cases.
fn crowded(method: &str) -> Option<fn(u64) -> String> {
    let row: fn(u64) -> String = match method {
        "btree" | "hash" => |n| format!("({n}, 7, 'v{n}')"),
        "rtree" => |n| format!("({n}, ST_POINT(3, 4, 4326))"),
        "fulltext" => |n| format!("({n}, 'same words')"),
        "json" => |n| format!("({n}, '{{\"kind\":\"k7\"}}')"),
        "inverted" => |n| format!("({n}, TO_VECTOR('[100,[7,99],[1,0.5]]', 100, 'FLOAT32', 'SPARSE'))"),
        "hybrid" => |n| format!("({n}, 'same words', TO_VECTOR('[1,2,3,4]', 4, 'FLOAT32'))"),
        "adjacency" => |n| format!("({n}, 1, 2, 3)"),
        "labels and reachability" => |n| format!("({n}, 'a1', 'a2', 3)"),
        "diskann" | "hnsw" | "ivf" => |n| format!("({n}, TO_VECTOR('[{}]', 16, 'FLOAT32'))", ["1"; 16].join(",")),
        "xml_path" | "xml_value" | "xml_property" | "xml_primary" => {
            |n| format!("({n}, XMLPARSE(DOCUMENT '<order id=\"7\"><item price=\"9\"><name>ink</name></item></order>' STRIP WHITESPACE))")
        }
        _ => return None,
    };
    Some(row)
}

/// `case`'s table in a database of files in `dir`, every row of one key,
/// its index made over `FEW` rows if `grown`, else over all of them, and
/// checkpointed. A transaction left open inserts as many rows again, its
/// changes in the pages of a second checkpoint. Then another inserts the
/// rest if `grown`, else deletes all but `FEW`, and commits, and the
/// database crashes. The database opened again, mended, and the open
/// transaction's session, kept until then.
fn crowded_crash(case: &Case, dir: &Path, grown: bool) -> (Database, Session) {
    const FEW: u64 = 20;
    let (crashed, _) = on_files(dir);
    (case.define)(&crashed);
    let s = crashed.session("S");
    case.insert(&s, 0..if grown { FEW } else { ROWS });
    s.commit().unwrap();
    create(case, &s);
    crashed.checkpoint().unwrap();
    let open = crashed.session("S");
    case.insert(&open, 2 * ROWS..3 * ROWS);
    crashed.checkpoint().unwrap();
    if grown {
        case.insert(&s, FEW..ROWS);
    } else {
        exec(&s, &format!("DELETE FROM {} WHERE N >= {FEW} AND N < {ROWS}", case.table)).unwrap();
    }
    s.commit().unwrap();
    drop((s, crashed));
    let (db, opened) = on_files(dir);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone > 0 && report.undone > 0), "{}: {opened:?}", case.method);
    (db, open)
}

/// The lines of what `case`'s indexes hold, `lines`, each B-link entry's
/// hint taken out. The hint is the table leaf the row was last read from,
/// the first four bytes of the entry's value, which a read sets and a
/// build leaves unset. It is only advice, which the table's read checks
/// (RULES.md D500).
fn unhinted(case: &Case, lines: Vec<String>) -> Vec<String> {
    if case.method != "btree" {
        return lines;
    }
    let unhint = |line: String| match line.rsplit_once(' ') {
        Some((entry, value)) if value.len() >= 8 => format!("{entry} 00000000{}", value.get(8..).unwrap_or_default()),
        _ => line,
    };
    lines.into_iter().map(unhint).collect()
}

/// Whether `case`'s index keeps its vectors as codes of a trained
/// quantizer.
fn coded(case: &Case) -> bool {
    case.create.iter().any(|sql| sql.contains("QUANTIZER = PQ"))
}

/// The lines of what `case`'s index holds, `lines`, each vector's words
/// taken out if it codes its vectors, its row kept. Recovery keeps the
/// codebook its log holds (RULES.md D1584), and an index built anew trains
/// one of the rows it is built of, so a vector's words read back of its
/// code differ though the index holds the same rows. What each word should
/// be under its own codebook is checked apart (`kept_alike`).
fn uncoded(case: &Case, lines: Vec<String>) -> Vec<String> {
    if !coded(case) {
        return lines;
    }
    lines.iter().map(|line| line.splitn(3, ' ').take(2).collect::<Vec<_>>().join(" ")).collect()
}

/// Asserts that each entry of `case`'s indexes in `db`, if it codes its
/// vectors, holds its row's vector now as its own codebook codes it.
fn kept_alike(case: &Case, db: &Database, when: &str) {
    if !coded(case) {
        return;
    }
    for name in case.indexes {
        let apart = db.index_kept_apart(name).unwrap_or_else(|e| panic!("{}: {name}: {e}", case.method));
        assert_eq!(apart, Vec::<String>::new(), "{}: {name} {when} keeps each row's vector", case.method);
    }
}

/// Whether `case`'s index numbers its documents in the order it is given
/// them, as a full-text index and a hybrid one's text do (RULES.md D86).
fn numbers(case: &Case) -> bool {
    matches!(case.method, "fulltext" | "hybrid")
}

/// The lines of what `case`'s indexes hold, `lines`, each document's
/// number taken out if the index numbers its documents, as one mended
/// numbers a document again after those it numbered before the crash and
/// one built anew numbers them from the first. The counts keep their
/// documents and their summed lengths, the next number dropped. A
/// document keeps its row and hash, a number's entry its row, hash and
/// length, and the term statistics, the rows of each hash and the stems
/// stay whole. The postings, kept in blocks by number, are left to what
/// `answers` reads of them.
fn renumbered(case: &Case, lines: Vec<String>) -> Vec<String> {
    if !numbers(case) {
        return lines;
    }
    let mut kept: Vec<String> = lines
        .into_iter()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            let (name, key, value) = (parts.next()?, parts.next()?, parts.next().unwrap_or_default());
            match key.get(..2)? {
                "43" => Some(format!("{name} {key} {}", value.get(..32).unwrap_or(value))),
                "44" => Some(format!("{name} {key}")),
                "4e" => Some(format!("{name} 4e {value}")),
                "50" | "51" => None,
                _ => Some(line),
            }
        })
        .collect();
    kept.sort_unstable();
    kept
}

/// The terms `answers` searches for.
const TERMS: [&str; 6] = ["word7", "word100", "word210", "filler", "kind3", "words"];

/// What a reader sees through `case`'s index in `db` if it numbers its
/// documents, the rows each term matches and each one's rank, which reads
/// the term's documents and the index's counts. Else nothing.
fn answers(case: &Case, db: &Database) -> Vec<String> {
    if !numbers(case) {
        return Vec::new();
    }
    let s = db.session("S");
    let ranked = |term: &str| -> Vec<String> {
        let sql = format!("SELECT N, RANK(BODY, '\"{term}\"') FROM {} WHERE CONTAINS(BODY, '\"{term}\"') = 1 ORDER BY N", case.table);
        let found = rows(&s, &sql).unwrap_or_else(|e| panic!("{}: {sql}: {e:?}", case.method));
        found.into_iter().map(|row| format!("{term} {row}")).collect()
    };
    TERMS.iter().flat_map(|term| ranked(term)).collect()
}

/// Drops `case`'s indexes in `db`, makes them again, and asserts that
/// they hold what `mended` holds, and that a reader sees through them
/// what it saw before.
fn rebuilt_alike(case: &Case, db: &Database, mended: Vec<String>) {
    kept_alike(case, db, "mended");
    let seen = answers(case, db);
    assert!(seen.is_empty() != numbers(case), "{}: a reader finds rows", case.method);
    let s = db.session("S");
    for name in case.indexes.iter().rev() {
        exec(&s, &format!("DROP INDEX {name}")).unwrap_or_else(|e| panic!("{}: drop {name}: {e:?}", case.method));
        s.commit().unwrap();
    }
    create(case, &s);
    kept_alike(case, db, "built anew");
    let entries = |lines| uncoded(case, renumbered(case, unhinted(case, lines)));
    alike(case, &entries(held(case, db)), &entries(mended));
    alike(case, &answers(case, db), &seen);
}

/// Verifies: [DESIGN] RULES.md D1497, D2750, D2751, D2752. Each built-in
/// method's index over rows that all share one key, reopened after a
/// crash, is mended to hold what the index built anew holds. Its key grew
/// from 20 rows at the checkpoint to 3000 committed after, past a page of
/// entries, or shrank from 3000 to 20, and 1000 more an open transaction
/// inserted, which a second checkpoint held, are undone and taken back.
/// So a hash or R-tree key's overflow is made and taken apart by mending
/// as a rebuild would.
#[test]
fn recovery_mends_each_index_of_one_key_to_what_a_rebuild_holds() {
    for case in cases() {
        let row = crowded(case.method).unwrap_or_else(|| panic!("{}: no row of one key", case.method));
        let case = Case { row, queries: Vec::new(), ..case };
        for grown in [true, false] {
            let scratch = Scratch::new(&format!("parallel-builds-crowded-{}-{grown}", case.method.replace(' ', "-")));
            let (db, open) = crowded_crash(&case, &scratch.path("db"), grown);
            let mended = held(&case, &db);
            rebuilt_alike(&case, &db, mended);
            drop(open);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1497, D2750, D1584. Each built-in method's index,
/// reopened after a crash in the middle of a transaction that inserted,
/// updated and deleted rows, its changes in a checkpoint's pages, and
/// after a committed one that did the same, is mended to hold what the index dropped and
/// built anew over the recovered table holds, record by record or row and
/// vector by row and vector, each structure sound. A full-text or hybrid
/// index numbers its documents again, so it holds the same documents,
/// lengths, term statistics and stems, and a reader finds the same rows
/// of each term at the same rank. An index coding its vectors holds the
/// rows the one built anew holds, each row's vector as its own codebook
/// codes it. So mending keeps every
/// entry it should and none of a change undone.
#[test]
fn recovery_mends_each_index_to_what_a_rebuild_holds() {
    for case in cases() {
        let scratch = Scratch::new(&format!("parallel-builds-rebuilt-{}", case.method.replace(' ', "-")));
        let (db, open) = crashed_mid_write(&case, &scratch.path("db"));
        let mended = held(&case, &db);
        rebuilt_alike(&case, &db, mended);
        drop(open);
    }
}
