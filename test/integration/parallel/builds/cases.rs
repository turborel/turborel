//! The index of each built-in method the parallel builds are tested on,
//! each over a table of its own, with the queries it answers.

use std::ops::Range;

use turborel::db::{Database, Session};

/// The rows each table is filled with first.
pub const ROWS: u64 = 3000;
/// The rows of each INSERT.
const BATCH: u64 = 250;
/// The accounts of the graph's transfers.
const ACCOUNTS: u64 = 200;

/// One method's index, its table and its queries.
pub struct Case {
    /// The method, as EXPLAIN names it.
    pub method: &'static str,
    /// Makes the schema S, its table and anything else the index needs.
    pub define: fn(&Database),
    /// The table written, of a column N numbering its rows.
    pub table: &'static str,
    /// The row numbered `n`, as a VALUES row of the table.
    pub row: fn(u64) -> String,
    /// The statements making the index.
    pub create: Vec<String>,
    /// The indexes they make.
    pub indexes: &'static [&'static str],
    /// The queries it answers, and what each one's plan shows of it, if
    /// anything.
    pub queries: Vec<(String, String)>,
    /// Whether its queries' rows are the same whatever order its entries
    /// were added in, as they are of any index but an approximate one.
    pub exact: bool,
}

impl Case {
    /// Inserts the rows numbered by `rows` through `s`, not committed.
    pub fn insert(&self, s: &Session, rows: Range<u64>) {
        for start in rows.clone().step_by(usize::try_from(BATCH).unwrap()) {
            let values: Vec<String> = (start..rows.end.min(start + BATCH)).map(self.row).collect();
            s.run(&format!("INSERT INTO {} VALUES {}", self.table, values.join(", "))).unwrap();
        }
    }
}

/// Makes schema S with `tables`.
fn schema(db: &Database, tables: &str) {
    db.schema(&format!("CREATE SCHEMA AUTHORIZATION S {tables}")).unwrap();
}

/// A random-looking number of `seed` in [0, 1), the same each run.
fn unit(seed: u64) -> f64 {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(0x2545_F491_4F6C_DD1D);
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    f64::from(u32::try_from(x >> 32).unwrap()) / 4_294_967_296.0
}

/// A vector of `dims` of row `n`, near one of 16 centres.
fn vector(n: u64, dims: u64) -> String {
    let centre = n % 16;
    let parts: Vec<String> =
        (0..dims).map(|d| format!("{}", ((unit(centre * 131 + d) * 10.0 + unit(n * 977 + d) * 2.0) * 100.0).round() / 100.0)).collect();
    format!("TO_VECTOR('[{}]', {dims}, 'FLOAT32')", parts.join(","))
}

/// Nearest queries of T's V, each plan showing `method`.
fn nearest(method: &str) -> Vec<(String, String)> {
    (0..5)
        .map(|q| {
            let query = vector(q * 7919 + 1_000_003, 16);
            (
                format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {query}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY"),
                method.to_owned(),
            )
        })
        .collect()
}

/// A table T of row numbers, keys and text.
fn keyed(db: &Database) {
    schema(db, "CREATE TABLE T (N INTEGER NOT NULL, K INTEGER, V VARCHAR(400))");
}

/// The row of T numbered `n`, its key of three rows each.
fn keyed_row(n: u64) -> String {
    format!("({n}, {}, 'v{n}')", n % 997)
}

/// Queries of T by key.
fn by_key(method: &str) -> Vec<(String, String)> {
    [5, 400, 996].iter().map(|k| (format!("SELECT N FROM T WHERE K = {k} ORDER BY N"), method.to_owned())).collect()
}

/// Queries of a graph BANK of accounts and transfers, pruned by its
/// reachability index and testing labels by its label index.
fn paths() -> Vec<(String, String)> {
    let path = |owner: u64| {
        format!(
            "SELECT A, B, C FROM GRAPH_TABLE (BANK MATCH ANY SHORTEST (a:Account)-[t:Transfer]->+(b:Account WHERE b.owner = 'o{owner}') COLUMNS (a.id AS A, b.id AS B, COUNT(t.*) AS C)) ORDER BY A, B"
        )
    };
    vec![(path(7), "reachability index BANK_TRANSFER_REACHABILITY".to_owned()), (path(31), "label index BANK_ACCOUNT_LABELS".to_owned())]
}

/// A graph BANK of `ACCOUNTS` accounts, and transfers between them.
fn bank(db: &Database) {
    schema(
        db,
        "CREATE TABLE ACCOUNT (ID VARCHAR(8) PRIMARY KEY, OWNER VARCHAR(20)) \
         CREATE TABLE TRANSFER (N INTEGER PRIMARY KEY, SRC VARCHAR(8) REFERENCES ACCOUNT, DST VARCHAR(8) REFERENCES ACCOUNT, AMOUNT INTEGER NOT NULL)",
    );
    let s = db.session("S");
    let accounts: Vec<String> = (0..ACCOUNTS).map(|a| format!("('a{a}', 'o{}')", a % 50)).collect();
    s.run(&format!("INSERT INTO ACCOUNT VALUES {}", accounts.join(", "))).unwrap();
    s.run(
        "CREATE PROPERTY GRAPH BANK VERTEX TABLES (ACCOUNT LABEL ACCOUNT PROPERTIES (ID, OWNER)) \
         EDGE TABLES (TRANSFER SOURCE KEY (SRC) REFERENCES ACCOUNT (ID) DESTINATION KEY (DST) REFERENCES ACCOUNT (ID) \
         LABEL TRANSFER PROPERTIES (N, AMOUNT))",
    )
    .unwrap();
    s.commit().unwrap();
}

/// A table T of XML documents.
fn documents(db: &Database) {
    schema(db, "CREATE TABLE T (N INTEGER, X XML(DOCUMENT))");
}

/// The document of row `n`, a tenth of them with a gift.
fn document(n: u64) -> String {
    let gift = if n % 10 == 9 { format!("<gift>g{n}</gift>") } else { String::new() };
    format!(
        "({n}, XMLPARSE(DOCUMENT '<order id=\"{n}\"><item price=\"{}\"><name>ink{}</name>{gift}</item></order>' STRIP WHITESPACE))",
        n % 97,
        n % 5
    )
}

/// Queries of T's documents, by an item's price, its plan showing `price`,
/// then by the gift of an order's number, showing `number`.
fn orders((price, number): (&str, &str)) -> Vec<(String, String)> {
    vec![
        ("SELECT N FROM T WHERE XMLEXISTS('//item[@price > 90]' PASSING BY REF X) ORDER BY N".to_owned(), price.to_owned()),
        ("SELECT N FROM T WHERE XMLEXISTS('/order[@id = \"79\"]/item/gift' PASSING BY REF X) ORDER BY N".to_owned(), number.to_owned()),
    ]
}

/// Every case, a method each, each of the four XML methods.
pub fn cases() -> Vec<Case> {
    let mut cases = vec![
        Case {
            method: "btree",
            define: keyed,
            table: "T",
            row: keyed_row,
            create: owned(&["CREATE INDEX T_K ON T (K)"]),
            indexes: &["T_K"],
            queries: by_key("T_K [btree]"),
            exact: true,
        },
        Case {
            method: "hash",
            define: keyed,
            table: "T",
            row: keyed_row,
            create: owned(&["CREATE INDEX T_K ON T (K) USING hash"]),
            indexes: &["T_K"],
            queries: by_key("T_K [hash]"),
            exact: true,
        },
        Case {
            method: "rtree",
            define: |db| schema(db, "CREATE TABLE T (N INTEGER, G GEOMETRY(4326))"),
            table: "T",
            row: |n| format!("({n}, ST_POINT({}, {}, 4326))", n % 61, n % 67),
            create: owned(&["CREATE INDEX T_G ON T (G) USING rtree"]),
            indexes: &["T_G"],
            queries: {
                [(5, 5), (60, 60), (0, 0)]
                    .iter()
                    .map(|(x, y)| {
                        (format!("SELECT N FROM T WHERE ST_INTERSECTS(G, ST_POINT({x}, {y}, 4326)) = 1 ORDER BY N"), "T_G".to_owned())
                    })
                    .collect()
            },
            exact: true,
        },
        Case {
            method: "fulltext",
            define: |db| schema(db, "CREATE TABLE T (N INTEGER, BODY VARCHAR(400))"),
            table: "T",
            row: |n| format!("({n}, 'word{} filler row {n} of kind{}')", n % 211, n % 7),
            create: owned(&["CREATE INDEX T_B ON T (BODY) USING fulltext"]),
            indexes: &["T_B"],
            queries: ["word7", "word210", "word3 kind3"]
                .iter()
                .map(|w| (format!("SELECT N FROM T WHERE TEXT_MATCHES(BODY, '{w}') ORDER BY N"), "T_B".to_owned()))
                .collect(),
            exact: true,
        },
        Case {
            method: "json",
            define: |db| schema(db, "CREATE TABLE T (N INTEGER, DOC VARCHAR(400))"),
            table: "T",
            row: |n| format!("({n}, '{{\"kind\":\"k{}\",\"n\":{},\"tags\":[\"t{}\"]}}')", n % 211, n % 13, n % 5),
            create: owned(&["CREATE INDEX T_D ON T (DOC) USING json"]),
            indexes: &["T_D"],
            queries: {
                vec![
                    ("SELECT N FROM T WHERE JSON_CONTAINS(DOC, '{\"kind\":\"k7\"}') ORDER BY N".to_owned(), "T_D".to_owned()),
                    ("SELECT N FROM T WHERE JSON_CONTAINS(DOC, '{\"n\":11,\"tags\":[\"t2\"]}') ORDER BY N".to_owned(), "T_D".to_owned()),
                ]
            },
            exact: true,
        },
        Case {
            method: "inverted",
            define: |db| schema(db, "CREATE TABLE T (N INTEGER, SV VECTOR(100, 257))"),
            table: "T",
            row: |n| {
                format!(
                    "({n}, TO_VECTOR('[100,[{},99],[{},0.5]]', 100, 'FLOAT32', 'SPARSE'))",
                    n % 98,
                    1.0 + f64::from(u32::try_from(n).unwrap()) / 10_000.0
                )
            },
            create: owned(&["CREATE VECTOR INDEX T_SV ON T (SV) ORGANIZATION INVERTED"]),
            indexes: &["T_SV"],
            queries: {
                [7, 50, 97]
                    .iter()
                    .map(|t| {
                        (format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(SV, TO_VECTOR('[100,[{t}],[1]]', 100, 'FLOAT32', 'SPARSE'), 'DOT') FETCH APPROX FIRST 5 ROWS ONLY"), "[inverted]".to_owned())
                    })
                    .collect()
            },
            exact: false,
        },
        Case {
            method: "hybrid",
            define: |db| schema(db, "CREATE TABLE T (N INTEGER PRIMARY KEY, BODY VARCHAR(400), EMB VECTOR(4))"),
            table: "T",
            row: |n| format!("({n}, 'filler word{} row {n}', {})", n % 211, vector(n, 4)),
            create: owned(&["CREATE HYBRID VECTOR INDEX T_H ON T (BODY, EMB)"]),
            indexes: &["T_H"],
            queries: {
                ["word7", "word100 filler"]
                    .iter()
                    .map(|w| (format!("SELECT * FROM HYBRID_SEARCH(INDEX = T_H, QUERY_TEXT = '{w}', QUERY_VECTOR = TO_VECTOR('[1,0,0,0]', 4, 'FLOAT32'), TOP_N = 5, CANDIDATES = 5) AS H"), "[hybrid]".to_owned()))
                    .collect()
            },
            exact: false,
        },
        Case {
            method: "adjacency",
            define: |db| {
                schema(db, "CREATE TABLE E (N INTEGER NOT NULL, SRC INTEGER NOT NULL, DST INTEGER NOT NULL, AMOUNT INTEGER NOT NULL)");
            },
            table: "E",
            row: |n| format!("({n}, {}, {}, {})", n % 100, (n * 7) % 100, n % 1000),
            create: owned(&["CREATE INDEX E_ADJ ON E (SRC, DST, AMOUNT) USING adjacency WITH (ADJACENCY.INCLUDE = 1)"]),
            indexes: &["E_ADJ"],
            queries: [5, 99].iter().map(|k| (format!("SELECT N, DST FROM E WHERE SRC = {k} ORDER BY N"), "E_ADJ".to_owned())).collect(),
            exact: true,
        },
        Case {
            method: "labels and reachability",
            define: bank,
            table: "TRANSFER",
            row: |n| format!("({n}, 'a{}', 'a{}', {})", n % ACCOUNTS, (n * 13 + 1) % ACCOUNTS, n % 1000),
            create: owned(&["CREATE LABEL INDEX ON GRAPH BANK", "CREATE REACHABILITY INDEX ON GRAPH BANK EDGE TABLE TRANSFER"]),
            indexes: &["BANK_ACCOUNT_LABELS", "BANK_TRANSFER_LABELS", "BANK_TRANSFER_REACHABILITY"],
            queries: paths(),
            exact: true,
        },
    ];
    for method in ["diskann", "hnsw", "ivf"] {
        cases.push(Case {
            method,
            define: |db| schema(db, "CREATE TABLE T (N INTEGER, V VECTOR(16, FLOAT32))"),
            table: "T",
            row: |n| format!("({n}, {})", vector(n, 16)),
            create: vec![format!("CREATE INDEX T_V ON T (V) USING {method} WITH ({}.METRIC = EUCLIDEAN)", method.to_ascii_uppercase())],
            indexes: &["T_V"],
            queries: nearest(&format!("T_V [{method}]")),
            exact: false,
        });
    }
    // Each kept as PQ codes, trained before any vector is linked or
    // placed, so each whole load trains on the fill's workers first.
    for (method, train) in [("diskann", ", DISKANN.TRAIN_AT = 1000"), ("hnsw", ", HNSW.TRAIN_AT = 1000"), ("ivf", "")] {
        let group = method.to_ascii_uppercase();
        cases.push(Case {
            method,
            define: |db| schema(db, "CREATE TABLE T (N INTEGER, V VECTOR(16, FLOAT32))"),
            table: "T",
            row: |n| format!("({n}, {})", vector(n, 16)),
            create: vec![format!("CREATE INDEX T_V ON T (V) USING {method} WITH ({group}.METRIC = EUCLIDEAN, {group}.QUANTIZER = PQ, {group}.PQ_BYTES = 4{train})")],
            indexes: &["T_V"],
            queries: nearest(&format!("T_V [{method}]")),
            exact: false,
        });
    }
    for (method, shown) in [
        ("xml_path", ("using I [xml_path]", "using I [xml_path]")),
        ("xml_value", ("using I [xml_value]", "using I [xml_value]")),
        ("xml_property", ("", "")),
        ("xml_primary", ("", "using I [xml_primary]")),
    ] {
        cases.push(Case {
            method,
            define: documents,
            table: "T",
            row: document,
            create: vec![format!("CREATE INDEX I ON T (X) USING {}", method.to_ascii_uppercase())],
            indexes: &["I"],
            queries: orders(shown),
            exact: true,
        });
    }
    cases
}

/// `statements` owned.
fn owned(statements: &[&str]) -> Vec<String> {
    statements.iter().map(|s| (*s).to_owned()).collect()
}
