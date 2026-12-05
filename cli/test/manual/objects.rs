//! The examples of the statements of a schema's objects, its sequence
//! generators, domains, assertions, collations, modules and temporary
//! tables, and of the remarks on objects, run as printed. Each page runs in
//! a database of its own, as ANN, of the schema its prose tells of.

use turborel::db::Database;

use super::Client;

/// ANN's schema alone.
const PLAIN: &str = "CREATE SCHEMA AUTHORIZATION ANN";

/// ANN's schema of the domain MONEY and the table LEDGER of the page of
/// CREATE DOMAIN.
const LEDGER: &str = "CREATE SCHEMA AUTHORIZATION ANN \
    CREATE DOMAIN MONEY AS DECIMAL(9,2) DEFAULT 0 CONSTRAINT NOT_NEGATIVE CHECK (VALUE >= 0) \
    CREATE TABLE LEDGER (ENTRY INTEGER, AMOUNT MONEY)";

/// Runs the examples of `page` as ANN, in a database of the schema
/// `schema` defines, after the SQL `set_up` if any.
pub(super) fn alone(page: &str, schema: &str, set_up: Option<&str>) {
    let db = Database::new();
    db.schema(schema).unwrap();
    let mut ann = Client::of(&db, "ANN");
    if let Some(sql) = set_up {
        ann.set_up(sql);
    }
    assert!(ann.page(page) > 0, "{page} shows its examples' output");
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.72, §11.73, §11.74] RULES.md
/// R-DOC-8. The examples of CREATE SEQUENCE, ALTER SEQUENCE and DROP
/// SEQUENCE run as printed.
#[test]
fn the_sequence_examples_run_as_printed() {
    for page in ["sql/statements/create-sequence.md", "sql/statements/alter-sequence.md", "sql/statements/drop-sequence.md"] {
        alone(page, PLAIN, None);
    }
}

/// Verifies: [ISO/IEC 9075:1992 §11.21 to §11.27, §11.34, §11.35]
/// RULES.md R-DOC-8. The examples of CREATE DOMAIN run as printed. Those
/// of ALTER DOMAIN, of LEDGER's rows 1, 50 and 2, 2000, and of DROP
/// DOMAIN, CREATE ASSERTION and DROP ASSERTION, of LEDGER empty, run of
/// the domain and table it makes.
#[test]
fn the_domain_and_assertion_examples_run_as_printed() {
    alone("sql/statements/create-domain.md", PLAIN, None);
    alone("sql/statements/alter-domain.md", LEDGER, Some("INSERT INTO LEDGER VALUES (1, 50), (2, 2000); COMMIT"));
    for page in ["sql/statements/drop-domain.md", "sql/statements/create-assertion.md", "sql/statements/drop-assertion.md"] {
        alone(page, LEDGER, None);
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.43, §11.44, §19.10] RULES.md
/// R-DOC-8. The examples of CREATE COLLATION, DROP COLLATION and SET
/// COLLATION run as printed.
#[test]
fn the_collation_examples_run_as_printed() {
    for page in ["sql/statements/create-collation.md", "sql/statements/drop-collation.md", "sql/statements/set-collation.md"] {
        alone(page, PLAIN, None);
    }
}

/// Verifies: [EXTENSION] RULES.md D3580, D3585; RULES.md R-DOC-8. The
/// examples of COMMENT ON run as printed.
#[test]
fn the_comment_examples_run_as_printed() {
    alone("sql/statements/comment.md", PLAIN, None);
}

/// Verifies: [ISO/IEC 9075-4:2006 draft §9.1, §9.22] RULES.md R-DOC-8.
/// The examples of CREATE MODULE and DROP MODULE run as printed.
#[test]
fn the_module_examples_run_as_printed() {
    for page in ["sql/statements/create-module.md", "sql/statements/drop-module.md"] {
        alone(page, PLAIN, None);
    }
}

/// Verifies: [ISO/IEC 9075:1992 §11.3, §13.11] RULES.md R-DOC-8. The
/// examples of DECLARE LOCAL TEMPORARY TABLE, of a persistent table
/// PERS, and the User's Guide's chapter of temporary tables run as
/// printed.
#[test]
fn the_temporary_table_examples_run_as_printed() {
    let pers = "CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE PERS (K INTEGER PRIMARY KEY)";
    alone("sql/statements/declare-local-temporary-table.md", pers, None);
    alone("user/09-temporary-tables.md", PLAIN, None);
}

/// Verifies: [ISO/IEC 9075-2:2023 §23.1] RULES.md R-DOC-8. The example of
/// GET DIAGNOSTICS in a compound statement run directly, and that of INTO
/// PROPERTY, run as printed.
#[test]
fn the_diagnostics_and_property_examples_run_as_printed() {
    for page in ["sql/statements/get-diagnostics.md", "sql/statements/into-property.md"] {
        alone(page, PLAIN, None);
    }
}
