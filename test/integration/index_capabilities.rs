//! \[EXTENSION\] What an index method declares it can do on its contract
//! (`IndexMethod`), which the database asks in place of its name: key
//! parts that are expressions (RULES.md D92), keys with a null (D403),
//! and a temporary table's entries (D49). A method a program registers,
//! as a plug-in is, declares each as the built-in ones do.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use turborel::catalog::{IndexDesc, TableDesc};
use turborel::db::{Database, Session};
use turborel::error::{Code, Result};
use turborel::index::{BTreeMethod, Index, IndexMethod, InstancePages, TemporaryIndexes};
use turborel::params::Params;
use turborel::value::{CompOp, DataType};

use crate::common::{exec, rows, sorted};

/// The method a program registers: a B-link tree's in memory, under its
/// own name, declaring each capability or none; counting the indexes it
/// makes of a temporary table's instance.
struct Declaring {
    name: &'static str,
    declares: bool,
    tree: BTreeMethod,
    instances: Arc<AtomicUsize>,
}

impl Declaring {
    fn new(name: &'static str, declares: bool, instances: &Arc<AtomicUsize>) -> Declaring {
        Declaring { name, declares, tree: BTreeMethod::in_memory(), instances: Arc::clone(instances) }
    }
}

impl IndexMethod for Declaring {
    fn name(&self) -> &'static str {
        self.name
    }
    fn supports(&self, op: CompOp) -> bool {
        self.tree.supports(op)
    }
    fn supports_prefix(&self, columns: usize, equal: usize, then: Option<CompOp>) -> bool {
        self.tree.supports_prefix(columns, equal, then)
    }
    fn supports_range(&self, columns: usize, equal: usize) -> bool {
        self.tree.supports_range(columns, equal)
    }
    fn ordered(&self) -> bool {
        self.tree.ordered()
    }
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>> {
        self.tree.create(columns)
    }
    fn create_on(&self, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
        self.tree.create_on(columns, on)
    }
    fn keys_expressions(&self) -> bool {
        self.declares
    }
    fn holds_nulls(&self, _columns: usize) -> bool {
        self.declares
    }
    fn temporary_indexes(&self) -> Option<&dyn TemporaryIndexes> {
        self.declares.then_some(self as &dyn TemporaryIndexes)
    }
}

impl TemporaryIndexes for Declaring {
    fn create_in(&self, pages: &InstancePages, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
        self.instances.fetch_add(1, Ordering::Relaxed);
        BTreeMethod::new(Arc::clone(&pages.pool), pages.file).create_on(columns, on)
    }
}

/// A database of table S.T, of 20 rows of K and V, and of temporary table
/// S.G; with methods DECLARING, declaring every capability, and PLAIN,
/// none; and the count of DECLARING's indexes of an instance.
fn database() -> (Database, Arc<AtomicUsize>) {
    let db = Database::new();
    let instances = Arc::new(AtomicUsize::new(0));
    db.register_index_method(Box::new(Declaring::new("declaring", true, &instances))).unwrap();
    db.register_index_method(Box::new(Declaring::new("plain", false, &instances))).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER, V VARCHAR(9))
           CREATE GLOBAL TEMPORARY TABLE G (K INTEGER) ON COMMIT PRESERVE ROWS",
    )
    .unwrap();
    let s = db.session("S");
    for k in 0..20 {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'v{k}')")).unwrap();
    }
    s.commit().unwrap();
    (db, instances)
}

/// The physical plan of `sql` in `s`.
fn plan(s: &Session, sql: &str) -> String {
    let shown = s.explain(sql, &Params::new()).unwrap();
    shown.split("-- physical:").nth(1).unwrap_or_default().to_owned()
}

/// Verifies: [EXTENSION] RULES.md D92: a method a program registers that
/// declares it keys expressions (`IndexMethod::keys_expressions`) is
/// given a key part that is one, each row's key the expression's value,
/// and its index is probed by it; one that does not is refused such a key
/// part (SQLCODE -103), as by name only btree and hash were taken before.
#[test]
fn a_method_declaring_expression_keys_is_given_them() {
    let (db, _) = database();
    let s = db.session("S");
    assert_eq!(exec(&s, "CREATE INDEX T_P ON T ((K + 1)) USING plain"), Err(Code::SyntaxRule));
    s.run("CREATE INDEX T_D ON T ((K + 1)) USING declaring").unwrap();
    s.commit().unwrap();
    let sql = "SELECT V FROM T WHERE K + 1 = 3";
    assert!(plan(&s, sql).contains("T_D"), "{}", plan(&s, sql));
    assert_eq!(rows(&s, sql).unwrap(), ["v2"]);
    assert_eq!(db.index_entries("T_D").unwrap(), 20);
}

/// Verifies: [DESIGN] RULES.md D403: a method a program registers that
/// declares it holds keys with a null (`IndexMethod::holds_nulls`) is
/// given the key of every row, a null in it or not, as a btree index not
/// a constraint's is; one that does not is given none of a null, as by
/// name only btree and hybrid indexes were before.
#[test]
fn a_method_declaring_keys_with_a_null_is_given_them() {
    let (db, _) = database();
    let s = db.session("S");
    s.run("INSERT INTO T VALUES (20, NULL)").unwrap();
    s.commit().unwrap();
    s.run("CREATE INDEX T_D ON T (K, V) USING declaring").unwrap();
    s.run("CREATE INDEX T_P ON T (K, V) USING plain").unwrap();
    s.commit().unwrap();
    assert_eq!((db.index_entries("T_D").unwrap(), db.index_entries("T_P").unwrap()), (21, 20));
}

/// Verifies: [DESIGN] RULES.md D49: a method a program registers that
/// declares it serves a temporary table (`IndexMethod::temporary_indexes`)
/// makes each session's entries in its instance's pages, which a probe of
/// that session's rows reads; one that does not is refused an index of a
/// temporary table (SQLCODE -103), as by name only the built-in methods
/// were taken before.
#[test]
fn a_method_declaring_temporary_tables_serves_them() {
    let (db, instances) = database();
    let (a, b) = (db.session("S"), db.session("S"));
    assert_eq!(exec(&a, "CREATE INDEX G_P ON G (K) USING plain"), Err(Code::SyntaxRule));
    a.run("CREATE INDEX G_D ON G (K) USING declaring").unwrap();
    for k in 0..50 {
        a.run(&format!("INSERT INTO G VALUES ({k})")).unwrap();
    }
    b.run("INSERT INTO G VALUES (7)").unwrap();
    let sql = "SELECT K FROM G WHERE K = 7";
    assert!(plan(&a, sql).contains("G_D"), "{}", plan(&a, sql));
    assert_eq!((sorted(&a, sql), sorted(&b, sql)), (vec!["7".to_owned()], vec!["7".to_owned()]));
    assert_eq!(instances.load(Ordering::Relaxed), 2, "an index of each session's instance");
}
