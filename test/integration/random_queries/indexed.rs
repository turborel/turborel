//! Random queries through an index of each method, alone, in parts and
//! spread [DESIGN] (RULES.md D1570, D1579, D1583, R-TEST-11). One table
//! holds a column for each method, each with its index, and each query
//! reads through one of them, a random probe of it and a random filter
//! beyond it, so the part's members give back fewer rows than they read
//! and the costing spreads it (RULES.md D1518). Each is run alone, in
//! parts on two threads, and spread over two members of the loopback
//! group (`spread.rs`), cut off, declining, failing a morsel or lost
//! midway as each query's seed draws, and the outcomes compared. Each
//! method's cut is so taken here, on the asking node, and on a member
//! cutting its own copy where it is told. EXPLAIN of each plan in parts
//! names the cut of an index scan only if its index cuts its probe when
//! asked, of a probe of `xml_value` compared with no value among them,
//! which is never cut.

use std::sync::Arc;

use turborel::db::{Database, Session};
use turborel::log::MemoryLog;
use turborel::value::{Decimal, Value};

use super::spread::{Loopback, PARTS, explained};
use super::{Outcome, agree, plan};
use crate::common::{Rng, exec, rows};

/// The rows of the table.
const ROWS: u32 = 1_200;
/// The words a text is made of.
const WORDS: [&str; 8] = ["amber", "birch", "cedar", "delta", "ember", "fjord", "grove", "heath"];
/// The kinds a document names.
const KINDS: [&str; 4] = ["red", "green", "blue", "gold"];

/// A sparse vector of 100 dimensions of FLOAT32 weights of `entries`.
fn sparse(entries: &[(u32, u32)]) -> String {
    let dims: Vec<String> = entries.iter().map(|(d, _)| d.to_string()).collect();
    let weights: Vec<String> = entries.iter().map(|(_, w)| format!("{}.{}", 1 + w / 10, w % 10)).collect();
    format!("TO_VECTOR('[100,[{}],[{}]]', 100, 'FLOAT32', 'SPARSE')", dims.join(","), weights.join(","))
}

/// A vector of 4 dimensions of FLOAT32 of `parts`.
fn dense(parts: [u32; 4]) -> String {
    format!("TO_VECTOR('[{},{},{},{}]', 4, 'FLOAT32')", parts[0], parts[1], parts[2], parts[3])
}

/// Row `k`'s values of table D (K, G, N, X, Y, T, J, SV, S, DV, HV, AV,
/// SRC, DST, XD, XV, HC, AC, DQ, DH), its shape a point at (X, Y) or, of
/// every third row, a short line from it, HV, AV, HC, AC, DQ and DH
/// holding DV's vector, its edge from SRC to DST and its order XD, a gift
/// in every seventh, and XV the same order.
fn row(k: u32) -> String {
    let text: Vec<&str> = (0..3).map(|i| WORDS[usize::try_from((k * 7 + i * 3) % 8).unwrap()]).collect();
    let kind = KINDS[usize::try_from(k % 4).unwrap()];
    let document = format!(r#"'{{"kind":"{kind}","n":{},"tags":["t{}"]}}'"#, k % 17, k % 5);
    let vector = sparse(&[(k % 23, k % 89), (k % 7 + 40, 5)]);
    let (x, y) = (k % 41, (k * 13) % 37);
    let shape = if k.is_multiple_of(3) { format!("LINESTRING ({x} {y}, {} {})", x + 2, y + 1) } else { format!("POINT ({x} {y})") };
    let dense = dense([k % 7, k % 11, k % 13, k % 17]);
    let gift = if k.is_multiple_of(7) { "<gift/>" } else { "" };
    let order = format!("XMLPARSE(DOCUMENT '<order k=\"{k}\"><item price=\"{}\">{gift}</item></order>' STRIP WHITESPACE)", k % 50);
    let edge = format!("{}, {}", k % 13, (k * 7) % 29);
    format!(
        "({k}, {}, {}, {x}, {y}, '{}', {document}, {vector}, ST_GEOMFROMTEXT('{shape}', 0), {dense}, {dense}, {dense}, {edge}, {order}, {order}, {dense}, {dense}, {dense}, {dense})",
        k % 9,
        (k * 31) % 101,
        text.join(" ")
    )
}

/// Schema I's table D of `ROWS` rows and its indexes, a B-link of (G, N),
/// a hash of N, an R-tree of (X, Y), a full-text index of T, a json index
/// of J, an inverted index of SV, an R-tree of the geometries S, an IVF
/// index of DV, an HNSW index of HV, a DiskANN index of AV, an adjacency
/// index of (SRC, DST), an `xml_path` index of XD, an `xml_value` index of
/// XV, an HNSW index of HC and a DiskANN index of AC that keep codes, an
/// IVF index of DQ coded by SQ8 that re-ranks, and a hybrid index of T and
/// DH whose vector part is IVF, in `db`, whose log a member reads. Each is
/// built on the table filled, so each vector index is trained as it is
/// built (RULES.md D1565): maintenance then finds nothing to train, and
/// leaves its fingerprint and count of changes as they were. A write after
/// them asks the database's maintenance to train any IVF part still not
/// trained.
fn made(db: &Database) {
    db.schema(
        "CREATE SCHEMA AUTHORIZATION I CREATE TABLE D (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, N INTEGER, \
         X DOUBLE PRECISION, Y DOUBLE PRECISION, T VARCHAR(100), J VARCHAR(200), SV VECTOR(100, 257), S GEOMETRY(0), \
         DV VECTOR(4, FLOAT32), HV VECTOR(4, FLOAT32), AV VECTOR(4, FLOAT32), SRC INTEGER NOT NULL, DST INTEGER NOT NULL, \
         XD XML(DOCUMENT), XV XML(DOCUMENT), HC VECTOR(4, FLOAT32), AC VECTOR(4, FLOAT32), \
         DQ VECTOR(4, FLOAT32), DH VECTOR(4, FLOAT32))",
    )
    .unwrap();
    let s = db.session("I");
    exec(&s, "SET SQL.FUNCTION_CALLS = 'ON'").unwrap();
    for first in (0..ROWS).step_by(200) {
        let values: Vec<String> = (first..first + 200).map(row).collect();
        exec(&s, &format!("INSERT INTO D VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    for index in [
        "CREATE INDEX D_GN ON D (G, N)",
        "CREATE INDEX D_N ON D (N) USING hash",
        "CREATE INDEX D_XY ON D (X, Y) USING rtree",
        "CREATE INDEX D_T ON D (T) USING fulltext",
        "CREATE INDEX D_J ON D (J) USING json",
        "CREATE VECTOR INDEX D_SV ON D (SV) ORGANIZATION INVERTED",
        "CREATE INDEX D_S ON D (S) USING rtree",
        "CREATE INDEX D_DV ON D (DV) USING ivf WITH (IVF.METRIC = EUCLIDEAN)",
        "CREATE INDEX D_HV ON D (HV) USING hnsw WITH (HNSW.METRIC = EUCLIDEAN)",
        "CREATE INDEX D_AV ON D (AV) USING diskann WITH (DISKANN.METRIC = EUCLIDEAN)",
        "CREATE INDEX D_SD ON D (SRC, DST) USING adjacency",
        "CREATE INDEX D_XD ON D (XD) USING xml_path",
        "CREATE INDEX D_XV ON D (XV) USING xml_value",
        "CREATE INDEX D_HC ON D (HC) USING hnsw WITH (HNSW.METRIC = EUCLIDEAN, HNSW.QUANTIZER = SQ8, HNSW.TRAIN_AT = 500)",
        "CREATE INDEX D_AC ON D (AC) USING diskann WITH (DISKANN.QUANTIZER = PQ, DISKANN.PQ_BYTES = 2, DISKANN.TRAIN_AT = 500)",
        "CREATE INDEX D_DQ ON D (DQ) USING ivf WITH (IVF.METRIC = EUCLIDEAN, IVF.QUANTIZER = SQ8, IVF.RERANK = ON)",
        "CREATE HYBRID VECTOR INDEX D_TH ON D (T, DH) PARAMETERS (VECTOR_IDX 'TYPE IVF, DISTANCE EUCLIDEAN')",
    ] {
        exec(&s, index).unwrap();
    }
    s.commit().unwrap();
    let stamps: Vec<_> = VECTORS.iter().map(|index| db.linked_stamp(index).unwrap()).collect();
    assert!(db.index_lists("D_DV").unwrap().unwrap().1.len() > 1, "IVF trained in its build");
    db.maintain().unwrap();
    let after: Vec<_> = VECTORS.iter().map(|index| db.linked_stamp(index).unwrap()).collect();
    assert_eq!(after, stamps, "each trained in its build");
    exec(&s, "UPDATE D SET G = G WHERE K = 0").unwrap();
    s.commit().unwrap();
}

/// The vector indexes of dense vectors, each trained as it is built.
const VECTORS: [&str; 5] = ["D_DV", "D_HV", "D_AV", "D_HC", "D_AC"];

/// A filter beyond any index's probe, of K, or of none.
fn beyond(rng: &mut Rng) -> String {
    match rng.below(3_usize) {
        0 => format!("MOD(K, {}) = {}", 2 + rng.below(5_usize), rng.below(2_usize)),
        1 => format!("K > {}", rng.below(600_usize)),
        _ => "1 = 1".to_owned(),
    }
}

/// A condition read through one of D's indexes, as its probe, of the
/// method drawn.
fn probe(rng: &mut Rng) -> String {
    match rng.below(9_usize) {
        0 => match rng.below(3_usize) {
            0 => format!("G = {}", rng.below(9_usize)),
            1 => format!("G = {} AND N < {}", rng.below(9_usize), rng.below(101_usize)),
            _ => format!("G BETWEEN {} AND {}", rng.below(4_usize), 4 + rng.below(5_usize)),
        },
        1 => format!("N = {}", rng.below(101_usize)),
        2 => {
            let (x, y) = (rng.below(30_usize), rng.below(30_usize));
            format!("X BETWEEN {x} AND {} AND Y BETWEEN {y} AND {}", x + 1 + rng.below(10_usize), y + 1 + rng.below(10_usize))
        }
        3 => match rng.below(3_usize) {
            0 => format!("TEXT_MATCHES(T, '{}')", rng.pick(&WORDS)),
            1 => format!(r#"CONTAINS(T, '"{}" & "{}"') = 1"#, rng.pick(&WORDS), rng.pick(&WORDS)),
            _ => format!(r#"CONTAINS(T, '"{}" | "{}%"') = 1"#, rng.pick(&WORDS), rng.pick(&WORDS).get(..2).unwrap_or_default()),
        },
        4 => {
            let (x, y) = (rng.below(30_usize), rng.below(30_usize));
            if rng.chance(50) {
                let (w, h) = (x + 2 + rng.below(10_usize), y + 2 + rng.below(10_usize));
                let window = format!("POLYGON (({x} {y}, {w} {y}, {w} {h}, {x} {h}, {x} {y}))");
                format!("ST_INTERSECTS(S, ST_GEOMFROMTEXT('{window}', 0)) = 1")
            } else {
                format!("ST_DISTANCE(S, ST_GEOMFROMTEXT('POINT ({x} {y})', 0)) <= {}", 1 + rng.below(8_usize))
            }
        }
        5 => match rng.below(2_usize) {
            0 => format!("JSON_VALUE(J, 'lax $.kind') = '{}'", rng.pick(&KINDS)),
            _ => format!("JSON_EXISTS(J, 'lax $ ? (@.n == {})')", rng.below(17_usize)),
        },
        6 => match rng.below(3_usize) {
            0 => format!("SRC = {}", rng.below(13_usize)),
            1 => format!("SRC = {} AND DST = {}", rng.below(13_usize), rng.below(29_usize)),
            _ => format!("DST = {}", rng.below(29_usize)),
        },
        7 => match rng.below(2_usize) {
            0 => format!("XMLEXISTS('//item[@price = \"{}\"]' PASSING BY REF XD)", rng.below(50_usize)),
            _ => "XMLEXISTS('//order[.//gift]/item' PASSING BY REF XD)".to_owned(),
        },
        // A lookup of `xml_value` compared with no value, which its index
        // never cuts, or with a value, which it does.
        _ => match rng.below(2_usize) {
            0 => format!("XMLEXISTS('//item[@price = \"{}\"]' PASSING BY REF XV)", rng.below(50_usize)),
            _ => "XMLEXISTS('//order[.//gift]/item' PASSING BY REF XV)".to_owned(),
        },
    }
}

/// A query of D read through one of its indexes: rows in order with
/// their shapes, or with calls of JSON and XML query operators of their
/// documents, which go to members as what made them (RULES.md D1509), a
/// count by group, the nearest rows of the inverted index by DOT or of
/// the IVF, HNSW or DiskANN index by EUCLIDEAN, a graph's alone, beyond a
/// filter or within a radius, or the best ranked of the full-text index,
/// with a condition or none; or a lateral derived table of such a read
/// for each row before it (`lateral`).
fn query(rng: &mut Rng) -> String {
    let (cond, other) = (probe(rng), beyond(rng));
    match rng.below(9_usize) {
        7 | 8 => lateral(rng, &other),
        0 => format!("SELECT K, G, N, S FROM D WHERE {cond} AND {other} ORDER BY K"),
        4 => format!(
            "SELECT K, JSON_VALUE(J, 'lax $.kind'), JSON_EXISTS(J, 'lax $.tags ? (@ == \"t{}\")'), \
             XMLEXISTS('//item[@price = \"{}\"]' PASSING BY REF XD) FROM D WHERE {cond} AND {other} ORDER BY K",
            rng.below(5_usize),
            rng.below(50_usize)
        ),
        1 => format!("SELECT G, COUNT(*), SUM(N) FROM D WHERE {cond} AND {other} GROUP BY G"),
        2 => format!("SELECT COUNT(*), MAX(K) FROM D WHERE {cond} AND {other}"),
        3 => {
            let pattern = format!(r#""{}" | "{}""#, rng.pick(&WORDS), rng.pick(&WORDS));
            let filter = if rng.chance(50) { format!("WHERE {other}") } else { String::new() };
            let first = 1 + rng.below(12_usize);
            format!("SELECT K, RANK(T, '{pattern}') AS R FROM D {filter} ORDER BY R DESC NULLS LAST FETCH FIRST {first} ROWS ONLY")
        }
        5 => nearest(rng, &other),
        // A nearest read of a graph or of the inverted index, drawn after
        // the others so the other arms' queries are those of their seeds.
        _ if rng.chance(67) => {
            let column = if rng.chance(50) { "HV" } else { "AV" };
            walked(rng, column, &other)
        }
        _ => {
            let near = sparse(&[(u32::try_from(rng.below(23_usize)).unwrap(), 10), (40 + u32::try_from(rng.below(7_usize)).unwrap(), 3)]);
            let filter = if rng.chance(50) { format!("WHERE {other}") } else { String::new() };
            let first = 1 + rng.below(12_usize);
            format!("SELECT K FROM D {filter} ORDER BY VECTOR_DISTANCE(SV, {near}, 'DOT') FETCH APPROX FIRST {first} ROWS ONLY")
        }
    }
}

/// \[DESIGN\] (RULES.md D1584) A nearest read of `column` through its
/// HNSW or DiskANN index, each part walking it whole, its rows with their
/// distances, alone, beyond the filter `other` or within a radius.
fn walked(rng: &mut Rng, column: &str, other: &str) -> String {
    let near = dense([0, 1, 2, 3].map(|_| u32::try_from(rng.below(17_usize)).unwrap()));
    let distance = format!("VECTOR_DISTANCE({column}, {near}, 'EUCLIDEAN')");
    let filter = match rng.below(3_usize) {
        0 => String::new(),
        1 => format!("WHERE {other}"),
        _ => format!("WHERE {distance} < {}", 2 + rng.below(12_usize)),
    };
    let first = 1 + rng.below(12_usize);
    format!("SELECT K, {distance} FROM D {filter} ORDER BY {distance} FETCH APPROX FIRST {first} ROWS ONLY")
}

/// \[DESIGN\] (RULES.md D1580) The nearest rows by EUCLIDEAN through an
/// IVF index, plain, coded and re-ranking, a hybrid index's IVF part, or
/// an HNSW or DiskANN index, plain or keeping codes,
/// filtered by none, by `other`, or by a condition refusing few, most or
/// all of the rows, or leaving fewer than asked, the condition asked of
/// each candidate as the index searches, after it, or as the plan
/// chooses. An IVF search of the k nearest is in rounds that widen as the
/// filter refuses entries.
fn nearest(rng: &mut Rng, other: &str) -> String {
    let near = dense([0, 1, 2, 3].map(|_| u32::try_from(rng.below(17_usize)).unwrap()));
    let column = rng.pick(&["DV", "HV", "AV", "HC", "AC", "DQ", "DH"]);
    let filter = match rng.below(6_usize) {
        0 => String::new(),
        1 => format!("WHERE {other}"),
        2 => "WHERE K >= 120".to_owned(),
        3 => "WHERE K < 130".to_owned(),
        4 => "WHERE K < 0".to_owned(),
        _ => "WHERE K < 4".to_owned(),
    };
    let hint = rng.pick(&["", " HINT (VECTOR_INFILTER)", " HINT (VECTOR_POSTFILTER)"]);
    let first = 1 + rng.below(12_usize);
    format!("SELECT K FROM D {filter} ORDER BY VECTOR_DISTANCE({column}, {near}, 'EUCLIDEAN') FETCH APPROX FIRST {first} ROWS ONLY{hint}")
}

/// \[DESIGN\] (RULES.md D1605) A lateral derived table read for each row
/// of D that `other` keeps, or of a batch of query vectors: a probe of the
/// B-link by the row's G, its first rows by K or grouped by set functions,
/// a filter of a scan by the row's N, or the IVF index's nearest rows to
/// its vector, LEFT at times.
fn lateral(rng: &mut Rng, other: &str) -> String {
    let first = 1 + rng.below(4_usize);
    let kept = other.replace('K', "D.K");
    let (from, kept, inner) = match rng.below(5_usize) {
        0 => {
            let n = rng.below(101_usize);
            ("D".to_owned(), kept, format!("SELECT E.K FROM D E WHERE E.G = D.G AND E.N < {n} ORDER BY E.K FETCH FIRST {first} ROWS ONLY"))
        }
        1 => ("D".to_owned(), kept, "SELECT COUNT(*) AS C, MAX(E.N) AS M FROM D E WHERE E.G = D.G AND E.K < D.K".to_owned()),
        2 => ("D".to_owned(), kept, format!("SELECT E.K FROM D E WHERE E.N = D.N + {} AND E.K <> D.K", rng.below(3_usize))),
        3 => {
            let near = format!("ORDER BY VECTOR_DISTANCE(E.DV, D.DV, 'EUCLIDEAN') FETCH APPROX FIRST {first} ROWS ONLY");
            ("D".to_owned(), kept, format!("SELECT E.K FROM D E {near}"))
        }
        _ => {
            let batch: Vec<String> =
                (0..20).map(|n| format!("({n}, {})", dense([0, 1, 2, 3].map(|_| u32::try_from(rng.below(17_usize)).unwrap())))).collect();
            let near = format!("ORDER BY VECTOR_DISTANCE(E.DV, B.DV, 'EUCLIDEAN') FETCH APPROX FIRST {first} ROWS ONLY");
            (format!("(VALUES {}) AS B (K, DV)", batch.join(", ")), "1 = 1".to_owned(), format!("SELECT E.K FROM D E {near}"))
        }
    };
    let name = if from == "D" { "D" } else { "B" };
    let (join, on) = if rng.chance(25_usize) { ("LEFT JOIN LATERAL", " ON TRUE") } else { (", LATERAL", "") };
    format!("SELECT {name}.K, X.* FROM {from} {join} ({inner}) AS X{on} WHERE {kept}")
}

/// Sessions of user I, alone, in parts on two threads, and spread over
/// two members.
fn sessions(db: &Database) -> [Session; 3] {
    let all = [db.session("I"), db.session("I"), db.session("I")];
    for (n, s) in all.iter().enumerate() {
        exec(s, "SET SQL.FUNCTION_CALLS = 'ON'").unwrap();
        if n > 0 {
            for set in PARTS {
                exec(s, set).unwrap();
            }
        }
    }
    exec(&all[2], "SET EXECUTOR.SPREAD_MEMBERS = 2").unwrap();
    all
}

/// The database, its loopback members and its three sessions, alone, in
/// parts and spread.
fn setting() -> (Database, Arc<Loopback>, [Session; 3]) {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    made(&db);
    let loopback = Loopback::set_on(&db);
    let all = sessions(&db);
    (db, loopback, all)
}

/// Asks `sql` in each of `sessions`, the members faulted as seed `own`
/// draws, and asserts the outcomes agree. It answers whether the query is
/// planned to spread and whether members gave morsels of it.
fn asked(loopback: &Loopback, [alone, parts, spread]: &[Session; 3], (own, sql): (u64, &str)) -> (bool, bool) {
    loopback.reseeded(own);
    let outcomes: [Outcome; 3] = [rows(alone, sql), rows(parts, sql), rows(spread, sql)];
    loopback.joined();
    assert!(outcomes[0].is_ok(), "TURBOREL_QUERY_SEED={own}: {sql}: {:?}", outcomes[0]);
    assert!(
        outcomes.iter().all(|o| agree(sql, &outcomes[0], o)),
        "TURBOREL_QUERY_SEED={own}: {sql}\nalone: {:?}\nin parts: {:?}\nspread: {:?}",
        outcomes[0],
        outcomes[1],
        outcomes[2]
    );
    let planned = explained(spread, &format!("EXPLAIN {sql}")).contains("spread over up to");
    let analyzed = explained(spread, &format!("EXPLAIN ANALYZE {sql}"));
    loopback.joined();
    (planned, analyzed.contains("morsels on members=") && !analyzed.contains("morsels on members=0"))
}

/// The indexes the part lines of `shown`, an EXPLAIN's text, name a cut
/// of, each `, cut by <order>s of <index>`.
fn named_cuts(shown: &str) -> Vec<&str> {
    let parts = shown.lines().filter(|line| line.contains("Parallel  (degree="));
    let words = parts.flat_map(|line| line.split(", cut by ").skip(1));
    words.filter_map(|word| word.split(" of ").nth(1)).map(|rest| rest.split([',', ')']).next().unwrap_or(rest)).collect()
}

/// Asserts of each index scan of the plan of `sql` in `parts`, made from
/// seed `own`, that its method cuts its probe as the plan takes it exactly
/// when its index gives cuts of it, and that EXPLAIN names a cut of an
/// index it scans only if the index cuts each such scan. It answers how
/// many scans are cut and how many are not.
fn cut_as_shown(parts: &Session, (own, sql): (u64, &str)) -> (usize, usize) {
    let scans = parts.scan_cuts(sql).unwrap_or_else(|e| panic!("TURBOREL_QUERY_SEED={own}: {sql}: {e}"));
    let shown = explained(parts, &format!("EXPLAIN {sql}"));
    for scan in &scans {
        assert_eq!(scan.planned, scan.cut, "TURBOREL_QUERY_SEED={own}: {sql}: {scan:?}\n{shown}");
    }
    for named in named_cuts(&shown) {
        let read = scans.iter().filter(|scan| scan.index == named);
        assert!(read.clone().all(|scan| scan.cut), "TURBOREL_QUERY_SEED={own}: {sql}: {named} named cut: {scans:?}\n{shown}");
    }
    let cut = scans.iter().filter(|scan| scan.cut).count();
    (cut, scans.len() - cut)
}

/// Verifies: [DESIGN] RULES.md D1565, D1570, D1579, D1580, D1583, D1584,
/// D1605; R-TEST-11. Random queries through a B-link, a hash, an R-tree, a
/// full-text, a json, an inverted, an IVF, an HNSW, a DiskANN, an
/// adjacency, an `xml_path` and an `xml_value` index, a coded HNSW and
/// DiskANN index, each built on the table filled and the vector ones
/// trained so, and an R-tree of geometries deciding a window's or a
/// distance's call, each with a filter beyond its probe, and lateral
/// derived tables of such reads for each row before them, give the same
/// outcome alone, in parts on two threads, and spread over two members
/// faulted at random. Some are planned to spread and have morsels given by
/// members. EXPLAIN of each in parts names the cut of an index it scans
/// only if its index cuts the scan's probe, which its method says before
/// the read, and some scans are cut and some not. Each query is made from
/// a seed of its own, and a failure prints it and the SQL.
#[test]
fn random_queries_through_each_index_answer_alike_spread() {
    let (db, loopback, sessions) = setting();
    let (seed, count) = plan();
    let mut seeds = Rng::new(seed ^ 0x5EED_0000_1583);
    let (mut planned, mut given, mut cut, mut whole) = (0_usize, 0_usize, 0_usize, 0_usize);
    for _ in 0_u64..count {
        let own = seeds.next();
        let sql = query(&mut Rng::new(own));
        let (spreads, gave) = asked(&loopback, &sessions, (own, &sql));
        (planned, given) = (planned + usize::from(spreads), given + usize::from(gave));
        let (scans_cut, scans_whole) = cut_as_shown(&sessions[1], (own, &sql));
        (cut, whole) = (cut + scans_cut, whole + scans_whole);
    }
    loopback.taken_off(&db);
    assert!(planned > 0 && given > 0, "{planned} queries planned to spread, members gave morsels of {given}");
    assert!(cut > 0 && whole > 0, "{cut} index scans cut, {whole} not");
}

/// The least recall at 10 of each vector index at default options, its
/// target accuracy of 90% (RULES.md D1580).
const LEAST_RECALL: f64 = 0.9;

/// The searches of each vector index whose recall is measured.
const SEARCHES: usize = 40;

/// The distances `sql` answers, its one column, in order.
fn distances(s: &Session, sql: &str) -> Vec<f64> {
    rows(s, sql).unwrap().iter().map(|d| d.parse().unwrap_or_else(|_| panic!("{sql}: {d} is no distance"))).collect()
}

/// Verifies: [EXTENSION] vector_standard §9.2 R9.4, RULES.md D1565,
/// D1580; R-TEST-11. The unquantized vector indexes of dense vectors, the
/// IVF index of DV, the HNSW index of HV and the DiskANN index of AV,
/// built on the table filled and trained so, at their default options,
/// each find at least 90% of the ten nearest of random vectors, a row
/// counted found if it is as near as the tenth exact one. The IVF index
/// meets it at the probes it measured as it trained, as no option sets
/// them. The quantized indexes and the hybrid index's vector part are
/// not held to the target here.
#[test]
fn each_vector_index_meets_its_target_accuracy_at_default_options() {
    let (db, loopback, [alone, ..]) = setting();
    let mut rng = Rng::new(plan().0 ^ 0xACC0_0000_1580);
    for column in ["DV", "HV", "AV"] {
        let (mut found, mut asked) = (0_usize, 0_usize);
        for _ in 0..SEARCHES {
            let near = dense([0, 1, 2, 3].map(|_| u32::try_from(rng.below(17_usize)).unwrap()));
            let distance = format!("VECTOR_DISTANCE({column}, {near}, 'EUCLIDEAN')");
            let sql = |how: &str| format!("SELECT {distance} FROM D ORDER BY {distance} FETCH {how} FIRST 10 ROWS ONLY");
            let exact = distances(&alone, &sql("EXACT"));
            let tenth = exact.last().copied().unwrap_or(f64::INFINITY);
            asked += exact.len();
            found += distances(&alone, &sql("APPROX")).iter().filter(|d| **d <= tenth).count().min(exact.len());
        }
        let recall = f64::from(u32::try_from(found).unwrap()) / f64::from(u32::try_from(asked.max(1)).unwrap());
        assert!(recall >= LEAST_RECALL, "{column}: recall@10 {recall}");
    }
    loopback.taken_off(&db);
}

/// Verifies: [EXTENSION] RULES.md D1515, D1519. A range of a B-link read
/// in parts under EXPLAIN ANALYZE, spread over members of which one's
/// link is lost midway as seed 13089481818611526540 draws, ends with the
/// rows read alone. It is a regression test (R-TEST-7), and fails without
/// its fix. It never ended while a link lost in memory closed at one end
/// alone, the member waiting for morsels released and this node for the
/// end of a morsel the member had begun (`spread.rs`).
#[test]
fn a_link_lost_midway_under_explain_analyze_ends() {
    let (db, loopback, sessions) = setting();
    let sql = "SELECT K, G, N, S FROM D WHERE G BETWEEN 1 AND 6 AND MOD(K, 5) = 0 ORDER BY K";
    asked(&loopback, &sessions, (13_089_481_818_611_526_540, sql));
    loopback.taken_off(&db);
}

/// Verifies: [DESIGN] RULES.md D1518, D1580. A filtered nearest read
/// through the IVF index, searched in rounds and planned to spread, has
/// members give morsels of its rounds while a round holds more morsels
/// than this node's threads, and gives them none once each round holds no
/// more, every round then read here, its rows the same each way, whatever
/// the members' faults. Its index's 34 lists are read in rounds of at
/// most 14, within sixteen threads. Its morsels of eight rows and members
/// of one thread each have the planner spread it at either degree, where
/// the morsels of four rows the other cases read cost more to take back
/// than a read asking six rows a morsel saves.
#[test]
fn a_round_of_no_more_morsels_than_threads_stays_here() {
    let (db, loopback, [alone, _, spread]) = setting();
    let sql = "SELECT K FROM D WHERE K < 130 ORDER BY VECTOR_DISTANCE(DV, TO_VECTOR('[3,5,7,9]', 4, 'FLOAT32'), 'EUCLIDEAN') \
               FETCH APPROX FIRST 6 ROWS ONLY HINT (VECTOR_INFILTER)";
    db.maintain().unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(16, 0))).unwrap();
    for set in ["SET EXECUTOR.MORSEL_ROWS = 8", "SET EXECUTOR.SPREAD_WORKERS = 1"] {
        exec(&spread, set).unwrap();
    }
    let expected = rows(&alone, sql);
    let last = std::cell::RefCell::new(String::new());
    let gave = |s: &Session| {
        let shown = explained(s, &format!("EXPLAIN ANALYZE {sql}"));
        loopback.joined();
        assert!(shown.contains("in rounds, spread over up to") && shown.contains("rounds="), "{shown}");
        let given = shown.contains("morsels on members=") && !shown.contains("morsels on members=0");
        last.replace(shown);
        given
    };
    assert_eq!(rows(&spread, sql), expected);
    loopback.joined();
    // The members fault as each seed draws, so some draw them whole.
    let some = (0..64).any(|seed| {
        loopback.reseeded(seed);
        gave(&spread)
    });
    assert!(some, "two threads here leave members morsels:\n{}", last.borrow());
    exec(&spread, "SET EXECUTOR.DEGREE = 16").unwrap();
    assert_eq!(rows(&spread, sql), expected);
    loopback.joined();
    let none = (0..16).all(|seed| {
        loopback.reseeded(seed);
        !gave(&spread)
    });
    assert!(none, "every round within this node's threads stays here:\n{}", last.borrow());
    loopback.taken_off(&db);
}
